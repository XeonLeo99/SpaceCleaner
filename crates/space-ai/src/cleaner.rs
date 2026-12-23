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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

#[derive(Default)]
pub struct CleanupProgress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub cancel: AtomicBool,
}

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
    RecycleContents,
    BackupAndClean,
    Official(OfficialCmd),
}

#[derive(Clone, Debug)]
pub struct CleanupJobItem {
    pub path: PathBuf,
    pub title: String,
    pub estimated_bytes: u64,
    pub action: CleanupActionKind,
    /// Missing only for explicitly requested, standalone maintenance commands.
    pub scanned: Option<ScannedTarget>,
}

#[derive(Clone, Copy, Debug)]
pub struct ScannedTarget {
    pub is_dir: bool,
    pub modified: i64,
    pub len: u64,
}

impl CleanupJobItem {
    fn recheck(&self) -> Result<()> {
        let Some(expected) = self.scanned else {
            if matches!(self.action, CleanupActionKind::Official(_)) && self.path.parent().is_none()
            {
                return Ok(());
            }
            bail!("没有有效的扫描记录");
        };
        let meta = fs::symlink_metadata(&self.path)?;
        let changed = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        if expected.is_dir != meta.is_dir()
            || (!meta.is_dir() && expected.len != meta.len())
            || (expected.modified > 0 && expected.modified != changed)
        {
            bail!("目标自扫描后已发生变化，请重新扫描");
        }
        Ok(())
    }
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CleanupItemOutcome {
    pub action: CleanupActionKind,
    pub estimated_bytes: u64,
    pub path: String,
    pub title: String,
    pub ok: bool,
    pub message: String,
    pub freed_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CleanupBatchReport {
    pub time: i64,
    pub drive_deltas: Vec<(char, i64)>,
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
    if !path.is_absolute() || path.parent().is_none() || path.file_name().is_none() {
        bail!("不能清理根目录或相对路径");
    }
    if let Some(reason) = check_hard_redline(path) {
        bail!("触发安全红线拦截：{reason}");
    }
    if !path.exists() {
        bail!("目标不存在：{}", path.display());
    }
    // Canonicalize to catch junctions/symlinks redirecting into redline directories.
    {
        let canon = fs::canonicalize(path)?;
        let stripped = canon
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        if let Some(reason) = check_hard_redline(Path::new(&stripped)) {
            bail!("目标解析后指向安全红线目录：{reason}");
        }
        #[cfg(windows)]
        if !stripped.eq_ignore_ascii_case(&path.to_string_lossy().replace('/', "\\")) {
            bail!("目标路径已改变或经过链接，已跳过");
        }
    }
    Ok(path.to_path_buf())
}

// A parent must not be usable to bypass protection of a descendant.
fn check_subtree(path: &Path) -> Result<()> {
    let mut stack = vec![path.to_owned()];
    while let Some(p) = stack.pop() {
        if let Some(reason) = check_hard_redline(&p) {
            bail!("包含受保护项目：{reason}");
        }
        let meta = fs::symlink_metadata(&p)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                bail!("包含重解析点，已跳过");
            }
        }
        if meta.is_symlink() {
            bail!("包含符号链接，已跳过");
        }
        if meta.is_dir() {
            for e in fs::read_dir(p)? {
                stack.push(e?.path());
            }
        }
    }
    Ok(())
}

pub fn find_backup_root(avoid_drive: Option<char>, min_bytes: u64) -> Option<PathBuf> {
    let drives = list_windows_drives();
    let best = drives
        .iter()
        .filter(|d| {
            Some(d.letter.to_ascii_uppercase()) != avoid_drive.map(|c| c.to_ascii_uppercase())
        })
        .filter(|d| d.avail >= min_bytes)
        .max_by_key(|d| d.avail)
        .or_else(|| {
            drives
                .iter()
                .filter(|d| d.avail >= min_bytes)
                .max_by_key(|d| d.avail)
        })?;
    Some(best.root.join(BACKUP_DIR_NAME))
}

pub fn execute_cleanup_batch(
    items: &[CleanupJobItem],
    progress: &CleanupProgress,
) -> CleanupBatchReport {
    progress.total.store(items.len(), Relaxed);
    let running_blockers = detect_running_blockers();
    let mut outcomes = Vec::with_capacity(items.len());
    let before = list_windows_drives();
    let mut backup_manifest: Option<BackupManifest> = None;

    for item in items {
        let vol_root = volume_root_of(&item.path);
        let free_before = vol_root
            .as_deref()
            .and_then(query_fs_space)
            .map(|s| s.avail);

        let res: Result<String> = if progress.cancel.load(Relaxed) {
            Err(anyhow::anyhow!("已停止，未执行"))
        } else if let Err(e) = item.recheck() {
            Err(e)
        } else {
            match item.action {
                CleanupActionKind::Official(cmd) => run_official_cmd(cmd, &item.path),
                CleanupActionKind::RecycleBin => (|| {
                    safe_recycle_path(&item.path)?;
                    Ok("已安全移入回收站".to_string())
                })(),
                CleanupActionKind::RecycleContents => (|| {
                    let dir = validate_cleanup_target(&item.path)?;
                    let mut skipped = 0;
                    for entry in fs::read_dir(dir)? {
                        if progress.cancel.load(Relaxed) {
                            bail!("已停止，部分内容可能已移入回收站");
                        }
                        if let Ok(entry) = entry
                            && safe_recycle_path(&entry.path()).is_ok()
                        {
                            continue;
                        }
                        skipped += 1;
                    }
                    if skipped > 0 {
                        bail!("部分完成，跳过 {skipped} 个占用、受保护或不可访问的项目");
                    }
                    Ok("内容已移入回收站，保留目录".into())
                })(),
                CleanupActionKind::BackupAndClean => (|| {
                    let valid = validate_cleanup_target(&item.path)?;
                    check_subtree(&valid)?;
                    let drive_char = valid.to_string_lossy().chars().next();
                    let need = item.estimated_bytes.saturating_add(512 * 1024 * 1024);
                    let manifest = match backup_manifest.as_mut() {
                        Some(m) => m,
                        None => {
                            let root = find_backup_root(drive_char, need).ok_or_else(|| {
                                anyhow::anyhow!("未找到足够空间的备份盘，已中止清理以保障安全")
                            })?;
                            let id = format!(
                                "backup_{}",
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)?
                                    .as_nanos()
                            );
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
                    let b_item = backup_single_path(
                        &valid,
                        &Path::new(&manifest.backup_dir).join(manifest.items.len().to_string()),
                    )?;
                    manifest.total_bytes = manifest.total_bytes.saturating_add(b_item.size_bytes);
                    manifest.items.push(b_item);
                    write_manifest(manifest)?;

                    // Clean contents while preserving directory shell (skipping locked files).
                    if progress.cancel.load(Relaxed) {
                        bail!("已备份，按要求停止清理");
                    }
                    item.recheck()?;
                    let saved = manifest.items.last().unwrap();
                    let skipped = clean_verified(&valid, Path::new(&saved.backup_path), progress)?;
                    if skipped > 0 {
                        bail!("已备份，部分完成（跳过 {skipped} 个占用项目）")
                    } else {
                        Ok("已备份并安全清理".to_string())
                    }
                })(),
            }
        };
        progress.done.fetch_add(1, Relaxed);

        let free_after = vol_root
            .as_deref()
            .and_then(query_fs_space)
            .map(|s| s.avail);
        let freed = match (free_before, free_after) {
            (Some(b), Some(a)) => a.saturating_sub(b),
            _ => 0,
        };

        match res {
            Ok(msg) => outcomes.push(CleanupItemOutcome {
                action: item.action,
                estimated_bytes: item.estimated_bytes,
                path: item.path.to_string_lossy().into_owned(),
                title: item.title.clone(),
                ok: true,
                message: msg,
                freed_bytes: freed,
            }),
            Err(e) => outcomes.push(CleanupItemOutcome {
                action: item.action,
                estimated_bytes: item.estimated_bytes,
                path: item.path.to_string_lossy().into_owned(),
                title: item.title.clone(),
                ok: false,
                message: e.to_string(),
                freed_bytes: freed,
            }),
        }
    }

    let mut volumes: HashSet<_> = items
        .iter()
        .filter_map(|j| j.path.to_str()?.chars().next())
        .map(|l| l.to_ascii_uppercase())
        .collect();
    if let Some(m) = &backup_manifest
        && let Some(l) = m.backup_dir.chars().next()
    {
        volumes.insert(l.to_ascii_uppercase());
    }
    let drive_deltas: Vec<_> = before
        .into_iter()
        .filter(|d| volumes.contains(&d.letter))
        .filter_map(|d| {
            Some((
                d.letter,
                query_fs_space(&d.root)?.avail as i64 - d.avail as i64,
            ))
        })
        .collect();
    let total_freed_bytes = drive_deltas
        .iter()
        .map(|(_, delta)| *delta)
        .sum::<i64>()
        .max(0) as u64;
    CleanupBatchReport {
        time: now_unix_secs(),
        drive_deltas,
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

pub fn same_file_contents(a: &Path, b: &Path) -> Result<bool> {
    use std::io::Read;
    let mut left = fs::File::open(a)?;
    let mut right = fs::File::open(b)?;
    if left.metadata()?.len() != right.metadata()?.len() {
        return Ok(false);
    }
    let mut buf = vec![0u8; 128 * 1024];
    let mut other = vec![0u8; buf.len()];
    loop {
        let n = left.read(&mut buf)?;
        if n == 0 {
            return Ok(right.read(&mut other)? == 0);
        }
        right.read_exact(&mut other[..n])?;
        if buf[..n] != other[..n] {
            return Ok(false);
        }
    }
}

// Walk the saved copy, not the live tree. Never recursively delete a live directory.
fn clean_verified(live: &Path, saved: &Path, progress: &CleanupProgress) -> Result<usize> {
    if progress.cancel.load(Relaxed) {
        bail!("已停止，未处理的文件保留原位");
    }
    validate_cleanup_target(live)?;
    if saved.is_file() {
        if !same_file_contents(live, saved)? {
            return Ok(1);
        }
        fs::remove_file(live)?;
        return Ok(0);
    }
    let mut skipped = 0;
    for entry in fs::read_dir(saved)? {
        let e = entry?;
        let file = live.join(e.file_name());
        if progress.cancel.load(Relaxed) {
            bail!("已停止，未处理的文件保留原位");
        }
        match clean_verified(&file, &e.path(), progress) {
            Ok(0) if e.file_type()?.is_dir() => {
                if fs::remove_dir(&file).is_err() {
                    skipped += 1;
                }
            }
            Ok(n) => skipped += n,
            Err(_) => skipped += 1,
        }
    }
    if skipped == 0 && fs::read_dir(live)?.next().is_some() {
        skipped = 1;
    }
    Ok(skipped)
}

fn write_manifest(m: &BackupManifest) -> Result<()> {
    let path = Path::new(&m.backup_dir).join("manifest.json");
    let data = serde_json::to_string_pretty(m)?;
    let tmp = path.with_extension("tmp");
    let mut f = fs::File::create(&tmp)?;
    std::io::Write::write_all(&mut f, data.as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, path)?;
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
                if let Ok(parsed) = serde_json::from_str::<BackupManifest>(&raw)
                    && Path::new(&parsed.backup_dir) == ent.path()
                    && parsed.id.starts_with("backup_")
                    && ent.file_name() == std::ffi::OsStr::new(&parsed.id)
                    && parsed.items.iter().all(|i| {
                        Path::new(&i.backup_path).starts_with(ent.path())
                            && !Path::new(&i.backup_path)
                                .components()
                                .any(|c| c == std::path::Component::ParentDir)
                            && check_hard_redline(Path::new(&i.original_path)).is_none()
                    })
                {
                    out.push(parsed);
                }
            }
        }
    }
    out.sort_by_key(|m| std::cmp::Reverse(m.created_secs));
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Conflict {
    #[default]
    KeepBoth,
    Skip,
    Replace,
}

fn restore_entry(
    src: &Path,
    dst: &Path,
    conflict: Conflict,
    progress: &CleanupProgress,
) -> Result<usize> {
    if progress.cancel.load(Relaxed) {
        bail!("已停止恢复，备份仍保留");
    }
    if check_hard_redline(dst).is_some() || !dst.is_absolute() || dst.parent().is_none() {
        bail!("无效恢复路径");
    }
    if let Some(existing) = dst.ancestors().find(|p| p.exists())
        && existing.parent().is_some()
    {
        validate_cleanup_target(existing)?;
    }
    if fs::symlink_metadata(src)?.is_symlink() {
        bail!("备份中含有链接");
    }
    if src.is_dir() {
        fs::create_dir_all(dst)?;
        let mut count = 0;
        for e in fs::read_dir(src)? {
            let e = e?;
            count += restore_entry(&e.path(), &dst.join(e.file_name()), conflict, progress)?;
        }
        return Ok(count);
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut target = dst.to_path_buf();
    if dst.exists() {
        match conflict {
            Conflict::Skip => return Ok(0),
            Conflict::Replace => {}
            Conflict::KeepBoth => {
                let name = dst.file_name().unwrap().to_string_lossy();
                for i in 1.. {
                    target = dst.with_file_name(format!("恢复-{i}-{name}"));
                    if !target.exists() {
                        break;
                    }
                }
            }
        }
    }
    if conflict == Conflict::Replace {
        fs::copy(src, &target)?;
    } else {
        let mut file = fs::File::create_new(&target)?;
        std::io::copy(&mut fs::File::open(src)?, &mut file)?;
    }
    Ok(1)
}
pub fn restore_backup(
    manifest: &BackupManifest,
    conflict: Conflict,
    progress: &CleanupProgress,
) -> Result<usize> {
    let mut restored = 0usize;
    for item in &manifest.items {
        let src = Path::new(&item.backup_path);
        let dst = Path::new(&item.original_path);
        if !src
            .canonicalize()?
            .starts_with(Path::new(&manifest.backup_dir).canonicalize()?)
        {
            bail!("备份路径不匹配");
        }
        restored += restore_entry(src, dst, conflict, progress)?;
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

fn run_official_cmd(cmd: OfficialCmd, scope: &Path) -> Result<String> {
    // A scoped suggestion must not silently clean another drive or another user's cache.
    if scope.parent().is_some() {
        let expected = validate_cleanup_target(scope)?;
        check_subtree(&expected)?;
        let result = match cmd {
            OfficialCmd::PipCachePurge => Command::new("pip").args(["cache", "dir"]).output()?,
            OfficialCmd::NpmCacheClean => Command::new("npm.cmd")
                .args(["config", "get", "cache"])
                .output()?,
            _ => bail!("系统维护命令不能用作目录清理"),
        };
        let configured = std::str::from_utf8(&result.stdout)?.trim();
        if !result.status.success() || !configured.eq_ignore_ascii_case(&expected.to_string_lossy())
        {
            bail!("工具默认缓存与所选目录不一致，已跳过");
        }
    }
    let output = match cmd {
        OfficialCmd::PipCachePurge => Command::new("pip").args(["cache", "purge"]).output()?,
        OfficialCmd::NpmCacheClean => Command::new("npm.cmd")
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
    check_subtree(&valid)?;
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
    fn changed_file_is_rejected_before_touching_it() {
        let path = std::env::temp_dir().join(format!("space-changed-{}.tmp", std::process::id()));
        fs::write(&path, b"replacement").unwrap();
        let job = CleanupJobItem {
            path: path.clone(),
            title: "test".into(),
            action: CleanupActionKind::RecycleBin,
            estimated_bytes: 1,
            scanned: Some(ScannedTarget {
                len: 1,
                is_dir: false,
                modified: 0,
            }),
        };
        assert!(job.recheck().is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn backup_clean_and_restore_roundtrip() {
        // GitHub's Windows runners may expose TEMP as an 8.3 path (RUNNER~1).
        // Give the test the same long absolute paths as a normal scanned tree.
        let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
        #[cfg(windows)]
        let temp = PathBuf::from(temp.to_str().unwrap().trim_start_matches(r"\\?\"));
        let base = temp.join(format!("sc_cleaner_test_{}", std::process::id()));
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

        let progress = CleanupProgress::default();
        let saved = Path::new(&manifest.items[0].backup_path);
        fs::write(&sample_file, b"different contents").unwrap();
        let extra = target_dir.join("new.txt");
        fs::write(&extra, b"new").unwrap();
        assert!(clean_verified(&target_dir, saved, &progress).unwrap() > 0);
        assert!(sample_file.exists() && extra.exists());
        fs::remove_file(extra).unwrap();
        fs::write(&sample_file, b"hello-spacecleaner").unwrap();
        let skipped = clean_verified(&target_dir, saved, &progress).unwrap();
        assert_eq!(skipped, 0);
        assert!(!sample_file.exists());

        let restored = restore_backup(&manifest, Conflict::KeepBoth, &progress).unwrap();
        assert_eq!(restored, 1);
        assert_eq!(fs::read(&sample_file).unwrap(), b"hello-spacecleaner");
        fs::write(&sample_file, b"newer").unwrap();
        restore_backup(&manifest, Conflict::KeepBoth, &progress).unwrap();
        assert_eq!(fs::read(&sample_file).unwrap(), b"newer");
        assert_eq!(
            fs::read(target_dir.join("恢复-1-entry.dat")).unwrap(),
            b"hello-spacecleaner"
        );

        delete_backup(&manifest).unwrap();
        assert!(!backup_dir.exists());
        let _ = fs::remove_dir_all(&base);
    }
}
