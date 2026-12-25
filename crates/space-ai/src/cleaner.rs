//! Safe cleanup executor:
//! - Mandatory hard-redline & symlink/canonicalize escape guard
//! - Running process blocker detection (Win32 ToolHelp32)
//! - Tier 0: Windows Recycle Bin only (`ITransferSource::RecycleItem`)
//! - Cross-drive backup or an explicitly confirmed, scan-bound build cache purge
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
mod build_cache;

#[derive(Default)]
pub struct CleanupProgress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub cancel: AtomicBool,
}

const BACKUP_DIR_NAME: &str = "SpaceCleanerBackups";
const MOVED_DIR_NAME: &str = "SpaceCleanerMoved";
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
    volume: u64,
    id: [u8; 16],
}

/// Capture when adding the target to the cleanup list. Never follow a final link.
pub fn file_identity(path: &Path) -> Result<FileIdentity> {
    inspect_target(path).map(|(identity, _)| identity)
}

fn reject_link(meta: &fs::Metadata) -> Result<()> {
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
fn inspect_target(path: &Path) -> Result<(FileIdentity, fs::Metadata)> {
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
fn inspect_target(path: &Path) -> Result<(FileIdentity, fs::Metadata)> {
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
fn inspect_target(_path: &Path) -> Result<(FileIdentity, fs::Metadata)> {
    bail!("当前平台不支持文件标识校验")
}

impl CleanupJobItem {
    fn expected_identity(&self) -> Result<FileIdentity> {
        self.scanned
            .and_then(|s| s.identity)
            .ok_or_else(|| anyhow::anyhow!("缺少文件标识，请重新扫描"))
    }

    fn recheck(&self) -> Result<()> {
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
pub struct JunctionManifest {
    pub id: String,
    pub created_secs: i64,
    pub original_path: String,
    pub target_path: String,
    pub move_dir: String,
    pub size_bytes: u64,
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
fn check_subtree(path: &Path) -> Result<()> {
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

pub fn find_backup_root(avoid_drive: Option<char>, min_bytes: u64) -> Option<PathBuf> {
    backup_destination(&list_windows_drives(), avoid_drive, min_bytes)
}

fn backup_destination(
    drives: &[space_core::model::DriveInfo],
    avoid_drive: Option<char>,
    min_bytes: u64,
) -> Option<PathBuf> {
    let best = drives
        .iter()
        .filter(|d| {
            Some(d.letter.to_ascii_uppercase()) != avoid_drive.map(|c| c.to_ascii_uppercase())
        })
        .filter(|d| d.avail >= min_bytes)
        .max_by_key(|d| d.avail)?;
    Some(best.root.join(BACKUP_DIR_NAME))
}

pub fn find_ntfs_destination(avoid_drive: Option<char>, min_bytes: u64) -> Option<PathBuf> {
    ntfs_destination(&list_windows_drives(), avoid_drive, min_bytes)
}

fn ntfs_destination(
    drives: &[space_core::model::DriveInfo],
    avoid_drive: Option<char>,
    min_bytes: u64,
) -> Option<PathBuf> {
    let best = drives
        .iter()
        .filter(|d| {
            Some(d.letter.to_ascii_uppercase()) != avoid_drive.map(|c| c.to_ascii_uppercase())
                && d.fs_name.eq_ignore_ascii_case("NTFS")
                && d.avail >= min_bytes
        })
        .max_by_key(|d| d.avail)?;
    Some(best.root.join(MOVED_DIR_NAME))
}

#[cfg(windows)]
fn is_ntfs_drive(drive_letter: char) -> bool {
    list_windows_drives().iter().any(|d| {
        d.letter.eq_ignore_ascii_case(&drive_letter) && d.fs_name.eq_ignore_ascii_case("NTFS")
    })
}

#[cfg(not(windows))]
fn is_ntfs_drive(_drive_letter: char) -> bool {
    false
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
                    recycle_checked(&valid, item.expected_identity()?)?;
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
                CleanupActionKind::BackupAndClean => (|| {
                    let valid = validate_cleanup_target(&item.path)?;
                    check_subtree(&valid)?;
                    let source = volume_root_of(&valid)
                        .ok_or_else(|| anyhow::anyhow!("无法确认当前盘符，已跳过"))?;
                    let drive_char = source.to_string_lossy().chars().next();
                    let need = item.estimated_bytes.saturating_add(512 * 1024 * 1024);
                    let manifest = match backup_manifest.as_mut() {
                        Some(m) => m,
                        None => {
                            let root = find_backup_root(drive_char, need).ok_or_else(|| {
                                anyhow::anyhow!("其他盘没有足够的空间存放副本，已保留原文件")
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
                    if volume_root_of(Path::new(&manifest.backup_dir)) == Some(source)
                        || file_identity(Path::new(&manifest.backup_dir))?.volume
                            == item.expected_identity()?.volume
                    {
                        bail!("副本和原文件在同一盘，已跳过")
                    }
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
                        Ok(format!(
                            "已转存到 {}，可从「清理记录 → 跨盘转存记录」还原",
                            manifest.backup_dir
                        ))
                    }
                })(),
                CleanupActionKind::MoveAndJunction => (|| {
                    let valid = validate_cleanup_target(&item.path)?;
                    if let Err(reason) = crate::rules::check_junction_eligible(&valid) {
                        bail!("{reason}");
                    }
                    check_subtree(&valid)?;
                    let source = volume_root_of(&valid)
                        .ok_or_else(|| anyhow::anyhow!("无法确认当前盘符，已跳过"))?;
                    let drive_char = source
                        .to_string_lossy()
                        .chars()
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("无效盘符"))?;
                    if !is_ntfs_drive(drive_char) {
                        bail!("仅支持从 NTFS 磁盘迁移并建立软链接");
                    }
                    let need = item.estimated_bytes.saturating_add(512 * 1024 * 1024);
                    let moved_root = find_ntfs_destination(Some(drive_char), need)
                        .ok_or_else(|| anyhow::anyhow!("未找到剩余空间足够的另一块 NTFS 磁盘"))?;
                    let jm = move_dir_with_junction(&valid, &moved_root, progress)?;
                    Ok(format!(
                        "已迁移至 {} 并建软链接，后续新缓存将自动写入目标盘",
                        jm.target_path
                    ))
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
    let meta = fs::symlink_metadata(src)?;
    reject_link(&meta)?;
    let is_dir = meta.is_dir();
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
    let saved_meta = fs::symlink_metadata(saved)?;
    reject_link(&saved_meta)?;
    let (live_id, live_meta) = inspect_target(live)?;
    if live_meta.is_dir() != saved_meta.is_dir() {
        return Ok(1);
    }
    if saved_meta.is_file() {
        // Reject hard links to the original and swaps during a long comparison.
        let saved_id = file_identity(saved)?;
        if live_id == saved_id
            || !same_file_contents(live, saved)?
            || file_identity(saved)? != saved_id
            || file_identity(live)? != live_id
            || progress.cancel.load(Relaxed)
        {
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

#[cfg(windows)]
fn create_ntfs_junction(link: &Path, target: &Path) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::GENERIC_WRITE;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            hDevice: *mut std::ffi::c_void,
            dwIoControlCode: u32,
            lpInBuffer: *const std::ffi::c_void,
            nInBufferSize: u32,
            lpOutBuffer: *mut std::ffi::c_void,
            nOutBufferSize: u32,
            lpBytesReturned: *mut u32,
            lpOverlapped: *mut std::ffi::c_void,
        ) -> i32;
    }

    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

    let canon = fs::canonicalize(target)?;
    let clean = canon
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_owned();
    let substitute = format!(r"\??\{clean}");
    let sub_w: Vec<u16> = substitute.encode_utf16().collect();
    let print_w: Vec<u16> = clean.encode_utf16().collect();
    let sub_bytes = u16::try_from(sub_w.len() * 2)?;
    let print_bytes = u16::try_from(print_w.len() * 2)?;
    let print_offset = sub_bytes
        .checked_add(2)
        .ok_or_else(|| anyhow::anyhow!("路径过长"))?;
    let path_buf_bytes = print_offset
        .checked_add(print_bytes)
        .and_then(|v| v.checked_add(2))
        .ok_or_else(|| anyhow::anyhow!("路径过长"))?;
    let reparse_data_len = 8u16
        .checked_add(path_buf_bytes)
        .ok_or_else(|| anyhow::anyhow!("路径过长"))?;

    let mut buf = Vec::with_capacity(8 + reparse_data_len as usize);
    buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf.extend_from_slice(&reparse_data_len.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&sub_bytes.to_le_bytes());
    buf.extend_from_slice(&print_offset.to_le_bytes());
    buf.extend_from_slice(&print_bytes.to_le_bytes());
    for u in sub_w {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    for u in print_w {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());

    fs::create_dir(link)?;
    let open_res = fs::File::options()
        .access_mode(GENERIC_WRITE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(link);
    let file = match open_res {
        Ok(f) => f,
        Err(e) => {
            let _ = fs::remove_dir(link);
            return Err(e.into());
        }
    };
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            buf.as_ptr().cast(),
            buf.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    drop(file);
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        let _ = fs::remove_dir(link);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn create_ntfs_junction(_link: &Path, _target: &Path) -> Result<()> {
    bail!("仅支持 Windows NTFS 软链接")
}

#[cfg(windows)]
fn is_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    fs::symlink_metadata(path)
        .map(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn is_reparse_point(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.is_symlink())
        .unwrap_or(false)
}

fn write_junction_manifest(m: &JunctionManifest) -> Result<()> {
    let path = Path::new(&m.move_dir).join("manifest.json");
    let data = serde_json::to_string_pretty(m)?;
    let tmp = path.with_extension("tmp");
    let mut f = fs::File::create(&tmp)?;
    std::io::Write::write_all(&mut f, data.as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, path)?;
    Ok(())
}

fn move_dir_with_junction(
    src: &Path,
    moved_root: &Path,
    progress: &CleanupProgress,
) -> Result<JunctionManifest> {
    let meta = fs::symlink_metadata(src)?;
    reject_link(&meta)?;
    if !meta.is_dir() {
        bail!("跨盘软链接仅支持目录，不支持单文件");
    }
    let id = format!(
        "link_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    );
    let move_dir = moved_root.join(&id);
    let safe_name = src
        .file_name()
        .map(|n| sanitize_backup_name(Path::new(n)))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "data".into());
    let dest_data = move_dir.join(safe_name);
    fs::create_dir_all(&move_dir)?;

    let size_bytes = match copy_dir_recursive(src, &dest_data) {
        Ok(n) => n,
        Err(e) => {
            let _ = fs::remove_dir_all(&move_dir);
            return Err(e);
        }
    };
    if progress.cancel.load(Relaxed) {
        let _ = fs::remove_dir_all(&move_dir);
        bail!("已停止迁移，原目录保留未动");
    }

    let staging_name = format!(
        ".sc_old_{}_{}",
        src.file_name().and_then(|n| n.to_str()).unwrap_or("dir"),
        id
    );
    let staging = src.with_file_name(staging_name);
    if let Err(e) = fs::rename(src, &staging) {
        let _ = fs::remove_dir_all(&move_dir);
        bail!("原目录正被程序占用，无法替换（已保留原目录）：{e}");
    }

    if let Err(e) = create_ntfs_junction(src, &dest_data) {
        let _ = fs::rename(&staging, src);
        let _ = fs::remove_dir_all(&move_dir);
        bail!("创建系统软链接失败（已还原原目录）：{e}");
    }

    let manifest = JunctionManifest {
        id,
        created_secs: now_unix_secs(),
        original_path: src.to_string_lossy().into_owned(),
        target_path: dest_data.to_string_lossy().into_owned(),
        move_dir: move_dir.to_string_lossy().into_owned(),
        size_bytes,
    };
    if let Err(e) = write_junction_manifest(&manifest) {
        let _ = fs::remove_dir(src);
        let _ = fs::rename(&staging, src);
        let _ = fs::remove_dir_all(&move_dir);
        return Err(e);
    }
    let _ = fs::remove_dir_all(&staging);
    Ok(manifest)
}

pub fn list_junctions() -> Vec<JunctionManifest> {
    let mut out = Vec::new();
    for drv in list_windows_drives() {
        let root = drv.root.join(MOVED_DIR_NAME);
        let Ok(rd) = fs::read_dir(root) else { continue };
        for ent in rd.flatten() {
            let mf = ent.path().join("manifest.json");
            if let Ok(raw) = fs::read_to_string(mf)
                && let Ok(parsed) = serde_json::from_str::<JunctionManifest>(&raw)
                && Path::new(&parsed.move_dir) == ent.path()
                && parsed.id.starts_with("link_")
                && Path::new(&parsed.target_path).starts_with(ent.path())
                && crate::rules::check_hard_redline(Path::new(&parsed.original_path)).is_none()
            {
                out.push(parsed);
            }
        }
    }
    out.sort_by_key(|m| std::cmp::Reverse(m.created_secs));
    out
}

pub fn junction_is_active(m: &JunctionManifest) -> bool {
    let orig = Path::new(&m.original_path);
    let target = Path::new(&m.target_path);
    target.is_dir() && is_reparse_point(orig)
}

pub fn restore_junction(manifest: &JunctionManifest, progress: &CleanupProgress) -> Result<u64> {
    let orig = Path::new(&manifest.original_path);
    let target = Path::new(&manifest.target_path);
    let move_dir = Path::new(&manifest.move_dir);
    if crate::rules::check_hard_redline(orig).is_some() {
        bail!("恢复目标触发安全红线");
    }
    if !target.is_dir() || is_reparse_point(target) {
        bail!("目标盘数据目录缺失或异常，已中止还原");
    }
    if let Some(root) = volume_root_of(orig)
        && let Some(space) = query_fs_space(&root)
        && space.avail < manifest.size_bytes.saturating_add(128 * 1024 * 1024)
    {
        bail!(
            "原盘剩余空间不足以迁回（需要至少 {}）",
            space_core::model::format_bytes(manifest.size_bytes)
        );
    }

    let had_link = is_reparse_point(orig);
    if orig.exists() && !had_link {
        bail!("原路径已被普通文件夹或文件占用，请先手动处理后再迁回");
    }
    if had_link {
        fs::remove_dir(orig)?;
    }

    match copy_dir_recursive(target, orig) {
        Ok(bytes) => {
            if !progress.cancel.load(Relaxed) {
                let _ = fs::remove_dir_all(move_dir);
            }
            Ok(bytes)
        }
        Err(e) => {
            let _ = fs::remove_dir_all(orig);
            if had_link {
                let _ = create_ntfs_junction(orig, target);
            }
            Err(e)
        }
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

/// Validates hard redlines + canonical path escape, then moves a single file/dir to Windows Recycle Bin.
pub fn safe_recycle_path(path: &Path) -> Result<()> {
    let valid = validate_cleanup_target(path)?;
    recycle_checked(&valid, file_identity(&valid)?)
}

fn recycle_checked(valid: &Path, expected: FileIdentity) -> Result<()> {
    check_subtree(valid)?;
    move_to_recycle_bin(valid, expected)
}

#[cfg(windows)]
fn move_to_recycle_bin(path: &Path, expected: FileIdentity) -> Result<()> {
    use anyhow::Context;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        BHID_Transfer, FOLDERID_RecycleBinFolder, IShellItem, ITransferSource, KF_FLAG_DEFAULT,
        SHCreateItemFromParsingName, SHGetKnownFolderItem, TSF_NORMAL,
    };
    use windows::core::HSTRING;

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // Balance both S_OK and S_FALSE, after dropping all Shell objects.
            unsafe { CoUninitialize() }
        }
    }

    // SAFETY: all Shell objects and the COM guard stay on the calling thread.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        let _apartment = Apartment;
        let bin: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)
                .context("无法打开系统回收站")?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let source: ITransferSource = item.GetParent()?.BindToHandler(None, &BHID_Transfer)?;
        if file_identity(path)? != expected {
            bail!("目标已被替换，已取消移入回收站");
        }
        // RecycleItem requires a recycle destination and returns the recycled item.
        // Never issue a delete request, even when this provider cannot recycle.
        source
            .RecycleItem(&item, &bin, TSF_NORMAL.0 as u32)
            .map_err(|e| anyhow::anyhow!("系统不支持回收此项目或移入回收站失败：{e}"))?;
        if path.try_exists()? {
            bail!("回收后原路径仍存在，无法确认操作完成");
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn move_to_recycle_bin(_path: &Path, _expected: FileIdentity) -> Result<()> {
    bail!("仅支持 Windows 回收站")
}

/// A Shell-identified item currently present in the Windows Recycle Bin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecycleEntry {
    /// Hex-encoded absolute Shell PIDL. This is an opaque identity, not a path.
    pub id: String,
    pub name: String,
    pub original_path: String,
    pub size: Option<u64>,
    pub deleted_secs: Option<i64>,
}

#[cfg(windows)]
mod recycle_bin {
    use super::*;
    use anyhow::Context;
    use windows::Win32::Storage::EnhancedStorage::{PKEY_FileName, PKEY_Size};
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        BHID_EnumItems, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_RENAMEONCOLLISION, FOF_SILENT,
        FOFX_EARLYFAILURE, FOLDERID_RecycleBinFolder, IEnumShellItems, IFileOperation, IShellItem,
        IShellItem2, KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetIDListFromObject,
        SHGetKnownFolderItem, SIGDN_PARENTRELATIVEEDITING,
    };
    use windows::core::{HSTRING, Interface};

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }

    fn initialize() -> Result<Apartment> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
                .ok()
                .context("初始化回收站 Shell COM apartment 失败")?;
        }
        Ok(Apartment)
    }

    fn bin() -> Result<IShellItem> {
        unsafe { SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None) }
            .context("无法打开系统回收站")
    }

    fn identity(item: &IShellItem) -> Result<String> {
        let pidl =
            unsafe { SHGetIDListFromObject(item) }.context("读取回收站项目 Shell identity 失败")?;
        anyhow::ensure!(!pidl.is_null(), "无法识别回收站项目");
        let size = unsafe { windows::Win32::UI::Shell::ILGetSize(Some(pidl)) } as usize;
        if size < 4 || size > 1024 * 1024 {
            unsafe { CoTaskMemFree(Some(pidl.cast())) };
            bail!("回收站项目 PIDL 长度无效");
        }
        let bytes = unsafe { std::slice::from_raw_parts(pidl.cast::<u8>(), size) };
        let id = format!("pidl:{}", hex_encode(bytes));
        unsafe { CoTaskMemFree(Some(pidl.cast())) };
        Ok(id)
    }

    fn hex_encode(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
        out
    }

    fn decode_id(id: &str) -> Result<Vec<u8>> {
        let raw = id
            .strip_prefix("pidl:")
            .ok_or_else(|| anyhow::anyhow!("回收站项目标识格式无效"))?;
        if raw.len() < 8
            || raw.len() > 2 * 1024 * 1024
            || raw.len() % 2 != 0
            || !raw.bytes().all(|b| b.is_ascii_hexdigit())
        {
            bail!("回收站项目标识格式无效");
        }
        let mut bytes = Vec::with_capacity(raw.len() / 2);
        for pair in raw.as_bytes().chunks_exact(2) {
            let s = std::str::from_utf8(pair)?;
            bytes.push(u8::from_str_radix(s, 16)?);
        }
        // Absolute PIDLs terminate with a zero-sized ITEMIDLIST. Reject malformed lengths.
        if bytes.len() < 4 || bytes[bytes.len() - 2..] != [0, 0] {
            bail!("回收站项目 Shell identity 无效");
        }
        Ok(bytes)
    }

    fn take_string(value: windows::core::PWSTR) -> Option<String> {
        if value.is_null() {
            return None;
        }
        // Shell strings are allocated with the COM task allocator.
        unsafe {
            let text = value.to_string().ok();
            CoTaskMemFree(Some(value.0.cast()));
            text.filter(|s| !s.is_empty())
        }
    }

    fn properties(item: &IShellItem, id: String) -> Result<RecycleEntry> {
        use windows::Win32::Foundation::PROPERTYKEY;
        use windows::Win32::Storage::EnhancedStorage::PKEY_ItemNameDisplay;
        use windows::Win32::UI::Shell::{PID_DISPLACED_DATE, PID_DISPLACED_FROM, PSGUID_DISPLACED};
        let item2: IShellItem2 = item.cast().context("无法读取回收站项目属性接口")?;
        let from_key = PROPERTYKEY {
            fmtid: PSGUID_DISPLACED,
            pid: PID_DISPLACED_FROM,
        };
        let date_key = PROPERTYKEY {
            fmtid: PSGUID_DISPLACED,
            pid: PID_DISPLACED_DATE,
        };
        let deleted_from = unsafe { item2.GetString(&from_key) }
            .ok()
            .and_then(take_string);
        let name = unsafe { item2.GetString(&PKEY_FileName) }
            .ok()
            .and_then(take_string)
            .filter(|s| !s.starts_with("$R"))
            .or_else(|| {
                unsafe { item.GetDisplayName(SIGDN_PARENTRELATIVEEDITING) }
                    .ok()
                    .and_then(take_string)
            })
            .or_else(|| {
                unsafe { item2.GetString(&PKEY_ItemNameDisplay) }
                    .ok()
                    .and_then(take_string)
            })
            .context("无法读取原文件名")?;
        anyhow::ensure!(
            Path::new(&name).file_name() == Some(std::ffi::OsStr::new(&name))
                && !name.contains([':', '/', '\\']),
            "无效的回收站文件名"
        );
        let original_path = deleted_from
            .filter(|s| Path::new(s).is_absolute())
            .map(|s| Path::new(&s).join(&name).display().to_string())
            .unwrap_or_default();
        let size = unsafe { item2.GetUInt64(&PKEY_Size) }.ok();
        let deleted_secs = unsafe { item2.GetFileTime(&date_key) }.ok().and_then(|ft| {
            let ticks = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
            i64::try_from(ticks / 10_000_000)
                .ok()
                .map(|s| s - 11_644_473_600)
        });
        Ok(RecycleEntry {
            id,
            name,
            original_path,
            size,
            deleted_secs,
        })
    }

    fn items(bin: &IShellItem) -> Result<Vec<IShellItem>> {
        let enumerator: IEnumShellItems =
            unsafe { bin.BindToHandler(None, &BHID_EnumItems) }.context("无法枚举系统回收站")?;
        let mut result = Vec::new();
        loop {
            let mut slot = [None];
            match unsafe { enumerator.Next(&mut slot, None) } {
                Ok(()) => match slot[0].take() {
                    Some(item) => result.push(item),
                    None => break,
                },
                Err(e) if e.code().0 as u32 == 1 => break,
                Err(e) => return Err(e).context("枚举回收站项目失败"),
            }
        }
        Ok(result)
    }

    fn find(id: &str) -> Result<(IShellItem, RecycleEntry)> {
        let wanted = format!("pidl:{}", hex_encode(&decode_id(id)?));
        let bin = bin()?;
        for item in items(&bin)? {
            if identity(&item).is_ok_and(|key| key == wanted) {
                let entry = properties(&item, wanted)?;
                return Ok((item, entry));
            }
        }
        bail!("回收站项目已不存在或标识不匹配")
    }

    pub(super) fn list() -> Result<(Vec<RecycleEntry>, usize)> {
        let _apartment = initialize()?;
        let bin = bin()?;
        let mut entries = Vec::new();
        let mut skipped = 0;
        for item in items(&bin)? {
            match identity(&item).and_then(|id| properties(&item, id)) {
                Ok(entry) => entries.push(entry),
                Err(_) => skipped += 1,
            }
        }
        entries.sort_by_key(|e| std::cmp::Reverse(e.deleted_secs));
        Ok((entries, skipped))
    }

    pub(super) fn apply(expected: &RecycleEntry, permanent: bool) -> Result<()> {
        let _apartment = initialize()?;
        let (item, entry) = find(&expected.id)?;
        anyhow::ensure!(&entry == expected, "回收站项目已变化，请刷新后重试");
        let operation: IFileOperation = unsafe {
            windows::Win32::System::Com::CoCreateInstance(
                &windows::Win32::UI::Shell::FileOperation,
                None,
                windows::Win32::System::Com::CLSCTX_ALL,
            )
        }
        .context("无法创建回收站操作")?;
        unsafe {
            operation.SetOperationFlags(
                FOF_SILENT
                    | FOF_NOCONFIRMATION
                    | FOF_NOERRORUI
                    | FOF_RENAMEONCOLLISION
                    | FOFX_EARLYFAILURE,
            )
        }
        .context("配置回收站操作失败")?;
        if permanent {
            // Delete only the live virtual Shell item, never its original path.
            unsafe { operation.DeleteItem(&item, None) }.context("无法彻底删除此项目")?;
        } else {
            let original = Path::new(&entry.original_path);
            anyhow::ensure!(
                original.is_absolute(),
                "找不到原位置，请在 Windows 回收站中还原"
            );
            let parent = original.parent().context("缺少原目录")?;
            let destination: IShellItem =
                unsafe { SHCreateItemFromParsingName(&HSTRING::from(parent), None) }
                    .context("原目录已移动或不存在，请先恢复该目录")?;
            unsafe { operation.MoveItem(&item, &destination, &HSTRING::from(&entry.name), None) }
                .context("无法还原此项目")?;
        }
        unsafe { operation.PerformOperations() }.context("Windows 未完成回收站操作")?;
        anyhow::ensure!(
            !unsafe { operation.GetAnyOperationsAborted()? }.as_bool(),
            "Windows 已取消操作"
        );
        for other in items(&bin()?)? {
            anyhow::ensure!(
                identity(&other)? != entry.id,
                "该项目仍在回收站中，请刷新后重试"
            );
        }
        Ok(())
    }
}

/// Enumerate items from the current user's Windows Recycle Bin.
pub fn list_recycle_bin() -> Result<(Vec<RecycleEntry>, usize)> {
    #[cfg(windows)]
    {
        recycle_bin::list()
    }
    #[cfg(not(windows))]
    {
        bail!("仅支持 Windows 回收站")
    }
}

/// Revalidate the selected Shell snapshot before moving or removing the item.
pub fn apply_recycle_item(entry: &RecycleEntry, permanent: bool) -> Result<()> {
    #[cfg(windows)]
    {
        recycle_bin::apply(entry, permanent)
    }
    #[cfg(not(windows))]
    {
        let _ = (entry, permanent);
        bail!("仅支持 Windows 回收站")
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
        assert!(backup_destination(&drives, Some('d'), 101).is_none());
        assert_eq!(
            backup_destination(&drives, Some('d'), 100),
            Some(drives[1].root.join(BACKUP_DIR_NAME))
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
        assert!(clean_verified(&live, &link, &CleanupProgress::default()).is_err());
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
            clean_verified(&live, &saved, &CleanupProgress::default()).unwrap(),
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
        let manifest = move_dir_with_junction(&orig, &moved_root, &progress).unwrap();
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
        assert!(!is_reparse_point(&orig));
        assert_eq!(fs::read(orig.join("cache.bin")).unwrap(), b"initial-cache");
        assert_eq!(fs::read(orig.join("future.bin")).unwrap(), b"new-write");
        assert!(!Path::new(&manifest.move_dir).exists());
    }
}
