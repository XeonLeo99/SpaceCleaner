//! Safe cleanup executor:
//! - Mandatory hard-redline & symlink/canonicalize escape guard
//! - Running process blocker detection (Win32 ToolHelp32)
//! - Tier 0: Windows Recycle Bin (`SHFileOperationW` with `FOF_ALLOWUNDO`)
//! - Tier 1/2: Cross-drive backup with `manifest.json` (aborts deletion if backup fails)
//! - Whitelisted official cleanup commands (never executes arbitrary LLM shell strings)
//! - Real volume free-space delta measurement & 7-day rollback management

use crate::rules::check_hard_redline;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use space_core::model::{list_windows_drives, now_unix_secs, query_fs_space};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const BACKUP_DIR_NAME: &str = "SpaceCleanerBackups";
const OBSERVE_DAYS: u32 = 7;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum OfficialCmd {
    PipCachePurge,
    NpmCacheClean,
    DismComponentCleanup,
    DeliveryOptimizationClean,
}

impl OfficialCmd {
    pub fn label(self) -> &'static str {
        match self {
            Self::PipCachePurge => "pip cache purge",
            Self::NpmCacheClean => "npm cache clean --force",
            Self::DismComponentCleanup => "DISM /StartComponentCleanup（保留更新回退）",
            Self::DeliveryOptimizationClean => "Delete-DeliveryOptimizationCache",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum CleanupActionKind {
    RecycleBin,
    BackupAndClean,
    Official(OfficialCmd),
}

#[derive(Clone, Debug)]
pub struct CleanupJobItem {
    pub path: PathBuf,
    pub title: String,
    pub estimated_bytes: u64,
    pub action: CleanupActionKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupItem {
    pub original_path: String,
    pub backup_path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupManifest {
    pub id: String,
    pub created_secs: i64,
    pub observe_days: u32,
    pub backup_dir: String,
    pub total_bytes: u64,
    pub items: Vec<BackupItem>,
}

#[derive(Clone, Debug)]
pub struct CleanupItemOutcome {
    pub path: String,
    pub title: String,
    pub ok: bool,
    pub message: String,
    pub freed_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct CleanupBatchReport {
    pub outcomes: Vec<CleanupItemOutcome>,
    pub total_freed_bytes: u64,
    pub backup_id: Option<String>,
    pub running_blockers: Vec<String>,
}

const KNOWN_CACHE_PROCESSES: &[(&str, &str)] = &[
    ("chrome.exe", "Chrome 浏览器"),
    ("msedge.exe", "Edge 浏览器"),
    ("code.exe", "VS Code"),
    ("java.exe", "Java / Gradle 守护进程"),
    ("wechat.exe", "微信"),
    ("qq.exe", "QQ"),
    ("jianyingpro.exe", "剪映专业版"),
];

#[cfg(windows)]
pub fn detect_running_blockers() -> Vec<String> {
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut found: HashSet<&'static str> = HashSet::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();
                for &(exe, label) in KNOWN_CACHE_PROCESSES {
                    if name == exe {
                        found.insert(label);
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    let mut list: Vec<String> = found.into_iter().map(String::from).collect();
    list.sort();
    list
}

#[cfg(not(windows))]
pub fn detect_running_blockers() -> Vec<String> {
    Vec::new()
}

pub fn validate_cleanup_target(path: &Path) -> Result<PathBuf> {
    if let Some(reason) = check_hard_redline(path) {
        bail!("触发安全红线拦截：{reason}");
    }
    if !path.exists() {
        bail!("目标不存在：{}", path.display());
    }
    // Canonicalize to catch junctions/symlinks redirecting into redline directories.
    if let Ok(canon) = fs::canonicalize(path) {
        let stripped = canon
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        if let Some(reason) = check_hard_redline(Path::new(&stripped)) {
            bail!("目标解析后指向安全红线目录：{reason}");
        }
    }
    Ok(path.to_path_buf())
}

pub fn find_backup_root(avoid_drive: Option<char>, min_bytes: u64) -> Option<PathBuf> {
    let drives = list_windows_drives();
    let best = drives
        .iter()
        .filter(|d| Some(d.letter.to_ascii_uppercase()) != avoid_drive.map(|c| c.to_ascii_uppercase()))
        .filter(|d| d.avail >= min_bytes)
        .max_by_key(|d| d.avail)
        .or_else(|| drives.iter().filter(|d| d.avail >= min_bytes).max_by_key(|d| d.avail))?;
    Some(best.root.join(BACKUP_DIR_NAME))
}

pub fn execute_cleanup_batch(items: &[CleanupJobItem]) -> CleanupBatchReport {
    let running_blockers = detect_running_blockers();
    let mut outcomes = Vec::with_capacity(items.len());
    let mut total_freed_bytes = 0u64;
    let mut backup_manifest: Option<BackupManifest> = None;

    for item in items {
        let vol_root = volume_root_of(&item.path);
        let free_before = vol_root.as_deref().and_then(query_fs_space).map(|s| s.avail);

        let res: Result<String> = match item.action {
            CleanupActionKind::Official(cmd) => run_official_cmd(cmd),
            CleanupActionKind::RecycleBin => (|| {
                let valid = validate_cleanup_target(&item.path)?;
                move_to_recycle_bin(&valid)?;
                Ok("已安全移入回收站".to_string())
            })(),
            CleanupActionKind::BackupAndClean => (|| {
                let valid = validate_cleanup_target(&item.path)?;
                let drive_char = valid.to_string_lossy().chars().next();
                let need = item.estimated_bytes.saturating_add(512 * 1024 * 1024);
                let manifest = match backup_manifest.as_mut() {
                    Some(m) => m,
                    None => {
                        let root = find_backup_root(drive_char, need).ok_or_else(|| {
                            anyhow::anyhow!("未找到足够空间的备份盘，已中止清理以保障安全")
                        })?;
                        let id = format!("backup_{}", now_unix_secs());
                        let dir = root.join(&id);
                        fs::create_dir_all(&dir)?;
                        backup_manifest = Some(BackupManifest {
                            id,
                            created_secs: now_unix_secs(),
                            observe_days: OBSERVE_DAYS,
                            backup_dir: dir.to_string_lossy().into_owned(),
                            total_bytes: 0,
                            items: Vec::new(),
                        });
                        backup_manifest.as_mut().unwrap()
                    }
                };
                let b_item = backup_single_path(&valid, Path::new(&manifest.backup_dir))?;
                manifest.total_bytes = manifest.total_bytes.saturating_add(b_item.size_bytes);
                manifest.items.push(b_item);
                write_manifest(manifest)?;

                // Clean contents while preserving directory shell (skipping locked files).
                let skipped = clean_path_contents(&valid)?;
                if skipped > 0 {
                    Ok(format!("已备份并清理（跳过 {skipped} 个占用文件）"))
                } else {
                    Ok("已备份并安全清理".to_string())
                }
            })(),
        };

        let free_after = vol_root.as_deref().and_then(query_fs_space).map(|s| s.avail);
        let freed = match (free_before, free_after) {
            (Some(b), Some(a)) => a.saturating_sub(b),
            _ => 0,
        };
        total_freed_bytes = total_freed_bytes.saturating_add(freed);

        match res {
            Ok(msg) => outcomes.push(CleanupItemOutcome {
                path: item.path.to_string_lossy().into_owned(),
                title: item.title.clone(),
                ok: true,
                message: msg,
                freed_bytes: freed,
            }),
            Err(e) => outcomes.push(CleanupItemOutcome {
                path: item.path.to_string_lossy().into_owned(),
                title: item.title.clone(),
                ok: false,
                message: e.to_string(),
                freed_bytes: freed,
            }),
        }
    }

    CleanupBatchReport {
        outcomes,
        total_freed_bytes,
        backup_id: backup_manifest.map(|m| m.id),
        running_blockers,
    }
}

fn volume_root_of(path: &Path) -> Option<PathBuf> {
    let s = path.to_string_lossy();
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some(PathBuf::from(format!("{}:\\", bytes[0] as char)))
    } else {
        None
    }
}

fn sanitize_backup_name(path: &Path) -> String {
    let s: String = path
        .to_string_lossy()
        .chars()
        .map(|c| match c {
            ':' | '\\' | '/' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect();
    let trimmed = s.trim_matches('_');
    if trimmed.chars().count() > 80 {
        trimmed.chars().take(80).collect()
    } else {
        trimmed.to_string()
    }
}

fn backup_single_path(src: &Path, backup_dir: &Path) -> Result<BackupItem> {
    let safe = sanitize_backup_name(src);
    let dst = backup_dir.join(safe);
    let is_dir = src.is_dir();
    let size_bytes = if is_dir {
        copy_dir_recursive(src, &dst)?
    } else {
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p)?;
        }
        fs::copy(src, &dst)?
    };
    Ok(BackupItem {
        original_path: src.to_string_lossy().into_owned(),
        backup_path: dst.to_string_lossy().into_owned(),
        is_dir,
        size_bytes,
    })
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<u64> {
    fs::create_dir_all(dst)?;
    let mut total = 0u64;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if ft.is_dir() {
            total = total.saturating_add(copy_dir_recursive(&entry.path(), &target)?);
        } else if ft.is_file() {
            total = total.saturating_add(fs::copy(entry.path(), target)?);
        }
    }
    Ok(total)
}

fn clean_path_contents(path: &Path) -> Result<usize> {
    if path.is_file() {
        fs::remove_file(path)?;
        return Ok(0);
    }
    let mut skipped = 0usize;
    for entry in fs::read_dir(path)? {
        let Ok(entry) = entry else {
            skipped += 1;
            continue;
        };
        let p = entry.path();
        let res = if p.is_dir() {
            fs::remove_dir_all(&p)
        } else {
            fs::remove_file(&p)
        };
        if res.is_err() {
            skipped += 1;
        }
    }
    Ok(skipped)
}

fn write_manifest(m: &BackupManifest) -> Result<()> {
    let path = Path::new(&m.backup_dir).join("manifest.json");
    let data = serde_json::to_string_pretty(m)?;
    fs::write(path, data)?;
    Ok(())
}

pub fn list_backups() -> Vec<BackupManifest> {
    let mut out = Vec::new();
    for drv in list_windows_drives() {
        let root = drv.root.join(BACKUP_DIR_NAME);
        let Ok(rd) = fs::read_dir(root) else { continue };
        for ent in rd.flatten() {
            let mf = ent.path().join("manifest.json");
            if let Ok(raw) = fs::read_to_string(mf) {
                if let Ok(parsed) = serde_json::from_str::<BackupManifest>(&raw) {
                    out.push(parsed);
                }
            }
        }
    }
    out.sort_by_key(|m| std::cmp::Reverse(m.created_secs));
    out
}

pub fn restore_backup(manifest: &BackupManifest) -> Result<usize> {
    let mut restored = 0usize;
    for item in &manifest.items {
        let src = Path::new(&item.backup_path);
        let dst = Path::new(&item.original_path);
        if !src.exists() {
            continue;
        }
        if item.is_dir {
            copy_dir_recursive(src, dst)?;
        } else {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(src, dst)?;
        }
        restored += 1;
    }
    Ok(restored)
}

pub fn delete_backup(manifest: &BackupManifest) -> Result<()> {
    let dir = Path::new(&manifest.backup_dir);
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

fn run_official_cmd(cmd: OfficialCmd) -> Result<String> {
    let output = match cmd {
        OfficialCmd::PipCachePurge => Command::new("pip").args(["cache", "purge"]).output()?,
        OfficialCmd::NpmCacheClean => Command::new("npm")
            .args(["cache", "clean", "--force"])
            .output()?,
        OfficialCmd::DismComponentCleanup => Command::new("dism.exe")
            .args(["/Online", "/Cleanup-Image", "/StartComponentCleanup"])
            .output()?,
        OfficialCmd::DeliveryOptimizationClean => Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-Command",
                "Delete-DeliveryOptimizationCache -Force",
            ])
            .output()?,
    };
    if output.status.success() {
        Ok(format!("官方命令执行成功：{}", cmd.label()))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "官方命令失败（{}）：{}",
            cmd.label(),
            stderr.trim().chars().take(200).collect::<String>()
        )
    }
}

/// Validates hard redlines + canonical path escape, then moves a single file/dir to Windows Recycle Bin.
pub fn safe_recycle_path(path: &Path) -> Result<()> {
    let valid = validate_cleanup_target(path)?;
    move_to_recycle_bin(&valid)
}

#[cfg(windows)]
fn move_to_recycle_bin(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
        SHFileOperationW,
    };

    // SHFileOperationW requires a double-null-terminated UTF-16 string.
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    wide.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd: null_mut(),
        wFunc: FO_DELETE,
        pFrom: wide.as_ptr(),
        pTo: null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: null_mut(),
        lpszProgressTitle: null(),
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 || op.fAnyOperationsAborted != 0 {
        bail!("移入回收站失败（错误码 {rc}）");
    }
    Ok(())
}

#[cfg(not(windows))]
fn move_to_recycle_bin(_path: &Path) -> Result<()> {
    bail!("仅支持 Windows 回收站")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redline_path_is_always_rejected_by_cleaner() {
        assert!(validate_cleanup_target(Path::new(r"C:\Windows\System32")).is_err());
        assert!(validate_cleanup_target(Path::new(r"C:\Temp\..\Windows\WinSxS")).is_err());
    }

    #[test]
    fn backup_clean_and_restore_roundtrip() {
        let base = std::env::temp_dir().join(format!("sc_cleaner_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let target_dir = base.join("sample_cache");
        let backup_dir = base.join("backup_001");
        fs::create_dir_all(&target_dir).unwrap();
        fs::create_dir_all(&backup_dir).unwrap();

        let sample_file = target_dir.join("entry.dat");
        fs::write(&sample_file, b"hello-spacecleaner").unwrap();

        let item = backup_single_path(&target_dir, &backup_dir).unwrap();
        let manifest = BackupManifest {
            id: "backup_001".into(),
            created_secs: 100,
            observe_days: 7,
            backup_dir: backup_dir.to_string_lossy().into_owned(),
            total_bytes: item.size_bytes,
            items: vec![item],
        };
        write_manifest(&manifest).unwrap();

        let skipped = clean_path_contents(&target_dir).unwrap();
        assert_eq!(skipped, 0);
        assert!(!sample_file.exists());

        let restored = restore_backup(&manifest).unwrap();
        assert_eq!(restored, 1);
        assert_eq!(fs::read(&sample_file).unwrap(), b"hello-spacecleaner");

        delete_backup(&manifest).unwrap();
        assert!(!backup_dir.exists());
        let _ = fs::remove_dir_all(&base);
    }
}
