//! Safe cleanup executor:
//! - Mandatory hard-redline & symlink/canonicalize escape guard
//! - Running process blocker detection (Win32 ToolHelp32)
//! - Tier 0: Windows Recycle Bin only (`ITransferSource::RecycleItem`)
//! - Cross-drive backup or NTFS Junction relocation + scan-bound build cache purge
//! - Whitelisted official cleanup commands (never executes arbitrary LLM shell strings)
//! - Real volume free-space delta measurement & rollback management

use crate::rules::check_hard_redline;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use space_core::model::{list_windows_drives, now_unix_secs, query_fs_space};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

mod backup;
mod build_cache;
mod junction;
mod recycle_bin;

pub use backup::{
    BackupItem, BackupManifest, Conflict, delete_backup, find_backup_root, list_backups,
    restore_backup, same_file_contents,
};
pub use junction::{
    JunctionManifest, find_ntfs_destination, junction_is_active, list_junctions, restore_junction,
};
pub use recycle_bin::{
    RecycleEntry, apply_recycle_item, apply_recycle_items, list_recycle_bin, safe_recycle_path,
};

#[derive(Default)]
pub struct CleanupProgress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub cancel: AtomicBool,
}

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
    MoveAndJunction,
    PurgeBuildCache,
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
    pub identity: Option<FileIdentity>,
}

/// Volume-scoped identity of a file or directory, independent of its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileIdentity {
    pub(super) volume: u64,
    id: [u8; 16],
}

/// Capture when adding the target to the cleanup list. Never follow a final link.
pub fn file_identity(path: &Path) -> Result<FileIdentity> {
    inspect_target(path).map(|(identity, _)| identity)
}

pub(super) fn reject_link(meta: &fs::Metadata) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            bail!("包含重解析点，已跳过");
        }
    }
    if meta.is_symlink() {
        bail!("包含符号链接，已跳过");
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn inspect_target(path: &Path) -> Result<(FileIdentity, fs::Metadata)> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };

    // Read attributes and the full 128-bit ID (including on ReFS) from one handle.
    let file = fs::File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    reject_link(&meta)?;
    Ok((handle_id(&file)?, meta))
}

#[cfg(windows)]
fn handle_id(file: &fs::File) -> Result<FileIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut info = std::mem::MaybeUninit::<FILE_ID_INFO>::uninit();
    // SAFETY: the handle stays open, and the buffer matches FileIdInfo exactly.
    let info = unsafe {
        if GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            info.as_mut_ptr().cast(),
            size_of::<FILE_ID_INFO>() as u32,
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        info.assume_init()
    };
    let identity = FileIdentity {
        volume: info.VolumeSerialNumber,
        id: info.FileId.Identifier,
    };
    if identity.id == [0; 16] || identity.id == [0xff; 16] {
        bail!("无法获取有效的文件标识");
    }
    Ok(identity)
}

#[cfg(unix)]
pub(super) fn inspect_target(path: &Path) -> Result<(FileIdentity, fs::Metadata)> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path)?;
    reject_link(&meta)?;
    let identity = FileIdentity {
        volume: meta.dev(),
        id: u128::from(meta.ino()).to_le_bytes(),
    };
    Ok((identity, meta))
}

#[cfg(not(any(windows, unix)))]
pub(super) fn inspect_target(_path: &Path) -> Result<(FileIdentity, fs::Metadata)> {
    bail!("当前平台不支持文件标识校验")
}

impl CleanupJobItem {
    pub(super) fn expected_identity(&self) -> Result<FileIdentity> {
        self.scanned
            .and_then(|s| s.identity)
            .ok_or_else(|| anyhow::anyhow!("缺少文件标识，请重新扫描"))
    }

    pub(super) fn recheck(&self) -> Result<()> {
        let Some(expected) = self.scanned else {
            if matches!(self.action, CleanupActionKind::Official(_)) && self.path.parent().is_none()
            {
                return Ok(());
            }
            bail!("没有有效的扫描记录");
        };
        let expected_id = self.expected_identity()?;
        let (identity, meta) = inspect_target(&self.path)?;
        let changed = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        if expected_id != identity
            || expected.is_dir != meta.is_dir()
            || (!meta.is_dir() && expected.len != meta.len())
            || (expected.modified > 0 && expected.modified != changed)
        {
            bail!("目标自扫描后已发生变化，请重新扫描");
        }
        Ok(())
    }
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

#[cfg(windows)]
pub fn detect_running_blockers() -> Vec<String> {
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut found = HashSet::new();
    let known: HashSet<_> = crate::knowledge::related_processes()
        .map(str::to_ascii_lowercase)
        .collect();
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
                if known.contains(&name) {
                    found.insert(name);
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    let mut list: Vec<String> = found.into_iter().collect();
    list.sort();
    list
}

#[cfg(not(windows))]
pub fn detect_running_blockers() -> Vec<String> {
    Vec::new()
}

/// Only report processes associated with a selected directory. Never persist
/// a machine-wide process list in a cleanup report.
pub fn job_blockers(items: &[CleanupJobItem]) -> Vec<String> {
    let running = detect_running_blockers();
    let mut relevant: Vec<_> = items
        .iter()
        .filter_map(|item| crate::knowledge::identify(&item.path))
        .flat_map(|entry| entry.related_processes.iter())
        .filter(|name| running.iter().any(|exe| exe.eq_ignore_ascii_case(name)))
        .cloned()
        .collect();
    relevant.sort();
    relevant.dedup();
    relevant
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
pub(super) fn check_subtree(path: &Path) -> Result<()> {
    let mut stack = vec![path.to_owned()];
    while let Some(p) = stack.pop() {
        if let Some(reason) = check_hard_redline(&p) {
            bail!("包含受保护项目：{reason}");
        }
        let meta = fs::symlink_metadata(&p)?;
        reject_link(&meta)?;
        if meta.is_dir() {
            for e in fs::read_dir(p)? {
                stack.push(e?.path());
            }
        }
    }
    Ok(())
}

pub(super) fn volume_root_of(path: &Path) -> Option<PathBuf> {
    let s = path.to_string_lossy();
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some(PathBuf::from(format!("{}:\\", bytes[0] as char)))
    } else {
        None
    }
}

pub(super) fn sanitize_backup_name(path: &Path) -> String {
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

pub(super) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<u64> {
    fs::create_dir_all(dst)?;
    let mut total = 0u64;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        reject_link(&meta)?;
        let target = dst.join(entry.file_name());
        if meta.is_dir() {
            total = total.saturating_add(copy_dir_recursive(&entry.path(), &target)?);
        } else if meta.is_file() {
            total = total.saturating_add(fs::copy(entry.path(), target)?);
        }
    }
    Ok(total)
}

pub fn execute_cleanup_batch(
    items: &[CleanupJobItem],
    progress: &CleanupProgress,
) -> CleanupBatchReport {
    execute_scanned_batch(items, progress, None)
}

pub fn execute_scanned_batch(
    items: &[CleanupJobItem],
    progress: &CleanupProgress,
    scan: Option<&space_core::model::Tree>,
) -> CleanupBatchReport {
    progress.total.store(items.len(), Relaxed);
    let running_blockers = job_blockers(items);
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
                CleanupActionKind::PurgeBuildCache => build_cache::purge(item, scan, progress),
                CleanupActionKind::Official(cmd) => run_official_cmd(cmd, item),
                CleanupActionKind::RecycleBin => (|| {
                    let valid = validate_cleanup_target(&item.path)?;
                    recycle_bin::recycle_checked(&valid, item.expected_identity()?)?;
                    Ok("已安全移入回收站".to_string())
                })(),
                CleanupActionKind::RecycleContents => (|| {
                    let dir = validate_cleanup_target(&item.path)?;
                    let mut skipped = 0;
                    let expected = item.expected_identity()?;
                    for entry in fs::read_dir(&dir)? {
                        if progress.cancel.load(Relaxed) {
                            bail!("已停止，部分内容可能已移入回收站");
                        }
                        // Moving a child changes the directory's mtime, but never its ID.
                        if file_identity(&dir)? != expected {
                            bail!("清理目录已被替换，已停止");
                        }
                        if let Ok(entry) = entry
                            && safe_recycle_path(&entry.path()).is_ok()
                        {
                            continue;
                        }
                        skipped += 1;
                    }
                    if skipped > 0 {
                        bail!("跳过 {skipped} 个占用、受保护或无法移入回收站的项目");
                    }
                    Ok("内容已移入回收站，保留目录".into())
                })(),
                CleanupActionKind::BackupAndClean => {
                    backup::execute_backup_clean(item, progress, &mut backup_manifest)
                }
                CleanupActionKind::MoveAndJunction => {
                    junction::execute_move_junction(item, progress)
                }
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

fn run_official_cmd(cmd: OfficialCmd, item: &CleanupJobItem) -> Result<String> {
    let scope = &item.path;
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
        item.recheck()?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir() -> tempfile::TempDir {
        // Windows runners may expose TEMP as an 8.3 path (RUNNER~1).
        let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
        #[cfg(windows)]
        let temp = PathBuf::from(temp.to_str().unwrap().trim_start_matches(r"\\?\"));
        tempfile::Builder::new()
            .prefix("sc_cleaner_")
            .tempdir_in(temp)
            .unwrap()
    }

    fn scanned_job(path: &Path) -> CleanupJobItem {
        let (identity, meta) = inspect_target(path).unwrap();
        CleanupJobItem {
            path: path.into(),
            title: "test".into(),
            action: CleanupActionKind::RecycleBin,
            estimated_bytes: meta.len(),
            scanned: Some(ScannedTarget {
                len: meta.len(),
                is_dir: meta.is_dir(),
                modified: meta
                    .modified()
                    .unwrap()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64,
                identity: Some(identity),
            }),
        }
    }

    #[test]
    fn transfer_never_falls_back_to_source_volume() {
        let drive = |letter: char, avail| space_core::model::DriveInfo {
            letter,
            root: format!("{letter}:\\").into(),
            label: String::new(),
            fs_name: "NTFS".into(),
            total: 1000,
            used: 1000 - avail,
            avail,
        };
        let drives = [drive('D', 900), drive('E', 100)];
        assert!(backup::backup_destination(&drives, Some('d'), 101).is_none());
        assert_eq!(
            backup::backup_destination(&drives, Some('d'), 100),
            Some(drives[1].root.join(backup::BACKUP_DIR_NAME))
        );
    }

    #[test]
    fn redline_path_is_always_rejected_by_cleaner() {
        assert!(validate_cleanup_target(Path::new(r"C:\Windows\System32")).is_err());
        assert!(validate_cleanup_target(Path::new(r"C:\Temp\..\Windows\WinSxS")).is_err());
    }

    #[test]
    fn changed_file_is_rejected_before_touching_it() {
        let dir = test_dir();
        let path = dir.path().join("changed.tmp");
        fs::write(&path, b"a").unwrap();
        let mut job = scanned_job(&path);
        job.scanned.as_mut().unwrap().modified = 0;
        job.recheck().unwrap();
        fs::write(&path, b"replacement").unwrap();
        assert!(job.recheck().is_err());
    }

    #[test]
    fn replacement_with_identical_size_and_mtime_is_rejected() {
        let dir = test_dir();
        let path = dir.path().join("target");
        fs::write(&path, b"original").unwrap();
        let job = scanned_job(&path);
        job.recheck().unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        // Keep the old inode/file record allocated so it cannot be reused.
        fs::rename(&path, dir.path().join("old")).unwrap();
        fs::write(&path, b"replaced").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert!(job.recheck().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"replaced");
    }

    #[test]
    fn missing_identity_and_replaced_directory_fail_closed() {
        let dir = test_dir();
        let target = dir.path().join("cache");
        fs::create_dir(&target).unwrap();
        let mut job = scanned_job(&target);
        job.action = CleanupActionKind::RecycleContents;
        job.scanned.as_mut().unwrap().modified = 0;
        job.recheck().unwrap();
        let identity = job.scanned.as_mut().unwrap().identity.take();
        assert!(job.recheck().is_err());
        job.scanned.as_mut().unwrap().identity = identity;
        fs::rename(&target, dir.path().join("old")).unwrap();
        fs::create_dir(&target).unwrap();
        assert!(job.recheck().is_err());
    }

    #[test]
    fn only_standalone_commands_can_omit_a_scan() {
        let dir = test_dir();
        let mut job = scanned_job(dir.path());
        job.scanned = None;
        assert!(job.recheck().is_err());
        job.action = CleanupActionKind::Official(OfficialCmd::PipCachePurge);
        assert!(job.recheck().is_err());
        job.path = PathBuf::new();
        job.recheck().unwrap();
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn directory_link_is_not_a_target_or_a_verified_backup() {
        let dir = test_dir();
        let live = dir.path().join("live");
        let other = dir.path().join("other");
        let link = dir.path().join("link");
        for path in [&live, &other] {
            fs::create_dir(path).unwrap();
            fs::write(path.join("match"), b"keep").unwrap();
        }
        // Junctions do not require the Windows symlink creation privilege.
        #[cfg(windows)]
        assert!(
            Command::new("cmd.exe")
                .current_dir(dir.path())
                .args(["/d", "/c", "mklink", "/J", "link", "other"])
                .output()
                .unwrap()
                .status
                .success()
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert!(file_identity(&link).is_err());
        assert!(check_subtree(dir.path()).is_err());
        assert!(backup::clean_verified(&live, &link, &CleanupProgress::default()).is_err());
        assert_eq!(fs::read(live.join("match")).unwrap(), b"keep");
    }

    #[cfg(windows)]
    #[test]
    fn denied_recycle_keeps_the_original() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        let dir = test_dir();
        let path = dir.path().join("locked.tmp");
        fs::write(&path, b"keep").unwrap();
        let identity = file_identity(&path).unwrap();
        let _lock = fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        assert!(safe_recycle_path(&path).is_err());
        assert_eq!(file_identity(&path).unwrap(), identity);
        assert_eq!(fs::read(&path).unwrap(), b"keep");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Reads current Windows Shell state, prints only a count"]
    fn shell_enumeration() {
        let result = list_recycle_bin().unwrap();
        println!("{} shell entries, {} skipped", result.0.len(), result.1);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Requires a local Windows Recycle Bin; only operates on a private test entry"]
    fn recycle_isolated_empty_file() {
        let dir = test_dir();
        let path = dir.path().join("space-cleaner-empty-test.tmp");
        fs::File::create_new(&path).unwrap();
        if let Err(error) = safe_recycle_path(&path) {
            assert!(
                path.try_exists().unwrap(),
                "source lost on error: {error:#}"
            );
            panic!("source retained: {error:#}");
        }
        assert!(!path.try_exists().unwrap());
        let find_test = || {
            let (entries, skipped) = list_recycle_bin().unwrap();
            let count = entries.len();
            let matching: Vec<_> = entries
                .into_iter()
                .filter(|e| Path::new(&e.original_path).parent() == Some(dir.path()))
                .collect();
            assert_eq!(
                matching.len(),
                1,
                "test entry missing: {count} listed, {skipped} skipped"
            );
            let entry = matching.into_iter().next().unwrap();
            assert_eq!(Path::new(&entry.original_path), path);
            entry
        };
        let entry = find_test();
        apply_recycle_item(&entry, false).unwrap();
        assert!(path.is_file());
        fs::write(&path, b"disposable").unwrap();
        safe_recycle_path(&path).unwrap();
        let entry = find_test();
        assert_eq!(entry.size, Some(10));
        apply_recycle_item(&entry, true).unwrap();
        assert!(!path.exists());
        assert!(
            list_recycle_bin()
                .unwrap()
                .0
                .iter()
                .all(|e| e.id != entry.id)
        );
    }

    #[test]
    fn hard_link_is_not_an_independent_backup() {
        let dir = test_dir();
        let live = dir.path().join("live");
        let saved = dir.path().join("saved");
        fs::write(&live, b"keep").unwrap();
        fs::hard_link(&live, &saved).unwrap();
        assert_eq!(
            backup::clean_verified(&live, &saved, &CleanupProgress::default()).unwrap(),
            1
        );
        assert_eq!(fs::read(&live).unwrap(), b"keep");
    }

    #[test]
    fn backup_clean_and_restore_roundtrip() {
        let base = test_dir();
        let target_dir = base.path().join("sample_cache");
        let backup_dir = base.path().join("backup_001");
        fs::create_dir_all(&target_dir).unwrap();
        fs::create_dir_all(&backup_dir).unwrap();

        let sample_file = target_dir.join("entry.dat");
        fs::write(&sample_file, b"hello-spacecleaner").unwrap();

        let item = backup::backup_single_path(&target_dir, &backup_dir).unwrap();
        let manifest = BackupManifest {
            id: "backup_001".into(),
            created_secs: 100,
            observe_days: 7,
            backup_dir: backup_dir.to_string_lossy().into_owned(),
            total_bytes: item.size_bytes,
            items: vec![item],
        };
        backup::write_manifest(&manifest).unwrap();

        let progress = CleanupProgress::default();
        let saved = Path::new(&manifest.items[0].backup_path);
        fs::write(&sample_file, b"different contents").unwrap();
        let extra = target_dir.join("new.txt");
        fs::write(&extra, b"new").unwrap();
        assert!(backup::clean_verified(&target_dir, saved, &progress).unwrap() > 0);
        assert!(sample_file.exists() && extra.exists());
        fs::remove_file(extra).unwrap();
        fs::write(&sample_file, b"hello-spacecleaner").unwrap();
        let skipped = backup::clean_verified(&target_dir, saved, &progress).unwrap();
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
    }

    #[cfg(windows)]
    #[test]
    fn junction_move_and_restore_roundtrip() {
        let base = test_dir();
        let src_parent = base.path().join("users").join("alice");
        let orig = src_parent.join(".demo_cache");
        let moved_root = base.path().join("SpaceCleanerMoved");
        fs::create_dir_all(&orig).unwrap();
        fs::write(orig.join("cache.bin"), b"initial-cache").unwrap();

        let progress = CleanupProgress::default();
        let manifest = junction::move_dir_with_junction(&orig, &moved_root, &progress).unwrap();
        assert!(junction_is_active(&manifest));
        // App writing to original path transparently lands on target_path!
        assert_eq!(fs::read(orig.join("cache.bin")).unwrap(), b"initial-cache");
        fs::write(orig.join("future.bin"), b"new-write").unwrap();
        assert_eq!(
            fs::read(Path::new(&manifest.target_path).join("future.bin")).unwrap(),
            b"new-write"
        );
        // Reparse point guard rejects double scanning/cleaning.
        assert!(file_identity(&orig).is_err());

        let restored_bytes = restore_junction(&manifest, &progress).unwrap();
        assert!(restored_bytes > 0);
        assert!(!junction::is_reparse_point(&orig));
        assert_eq!(fs::read(orig.join("cache.bin")).unwrap(), b"initial-cache");
        assert_eq!(fs::read(orig.join("future.bin")).unwrap(), b"new-write");
        assert!(!Path::new(&manifest.move_dir).exists());
    }
}
