use crate::mft;
use crate::model::{F_CLOUD_PLACEHOLDER, F_DENIED, F_HIDDEN, F_REPARSE, NodeKind};
use rayon::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Instant;

// A read failed in this directory itself. Don't propagate this to ancestors:
// their other children can still be compared independently.
pub const F_INCOMPLETE: u8 = 1 << 4;

pub struct RawNode {
    pub name: Box<str>,
    pub kind: NodeKind,
    pub alloc: u64,
    pub apparent: u64,
    pub mtime: i64,
    pub ctime: i64,
    pub atime: i64,
    pub flags: u8,
    pub children: Vec<RawNode>,
}

#[derive(Default)]
pub struct ScanProgress {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub bytes: AtomicU64,
    pub errors: AtomicU64,
    denied: AtomicU64,
    missing: AtomicU64,
    busy: AtomicU64,
    pub cancel: AtomicBool,
    pub current_path: Mutex<String>,
}

#[derive(Clone, Copy, Default, Debug, serde::Serialize, PartialEq, Eq)]
pub struct ReadErrors {
    pub total: u64,
    pub denied: u64,
    pub missing: u64,
    pub busy: u64,
}

impl std::fmt::Display for ReadErrors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let other = self
            .total
            .saturating_sub(self.denied + self.missing + self.busy);
        let counts = [
            ("拒绝访问", self.denied),
            ("已不存在", self.missing),
            ("被占用", self.busy),
            ("其他错误", other),
        ];
        let mut separator = "";
        for (name, count) in counts {
            if count > 0 {
                write!(f, "{separator}{name} {count} 处")?;
                separator = " · ";
            }
        }
        Ok(())
    }
}

impl ScanProgress {
    fn record_error(&self, flags: &mut u8, error: &std::io::Error) {
        *flags |= F_INCOMPLETE;
        self.errors.fetch_add(1, Relaxed);
        let counter = match (error.raw_os_error(), error.kind()) {
            (Some(32 | 33), _) => &self.busy, // Windows sharing / lock violation
            (_, std::io::ErrorKind::PermissionDenied) => {
                *flags |= F_DENIED;
                &self.denied
            }
            (_, std::io::ErrorKind::NotFound) => &self.missing,
            _ => return,
        };
        counter.fetch_add(1, Relaxed);
    }
    pub fn read_errors(&self) -> ReadErrors {
        ReadErrors {
            total: self.errors.load(Relaxed),
            denied: self.denied.load(Relaxed),
            missing: self.missing.load(Relaxed),
            busy: self.busy.load(Relaxed),
        }
    }
}

pub struct ScanResult {
    pub root: Option<RawNode>,
    pub error: Option<String>,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub used_mft: bool,
}

impl ScanResult {
    fn from_root(
        mut root: RawNode,
        progress: &ScanProgress,
        started: Instant,
        used_mft: bool,
    ) -> Self {
        let cancelled = progress.cancel.load(Relaxed);
        if cancelled {
            // An interrupted walk may have skipped arbitrary siblings.
            root.flags |= F_INCOMPLETE;
        }
        Self {
            root: Some(root),
            error: None,
            cancelled,
            elapsed_ms: started.elapsed().as_millis() as u64,
            used_mft,
        }
    }
}

#[cfg(test)]
mod error_tests {
    use super::*;
    #[test]
    fn separates_permission_failures_from_transient_io() {
        let progress = ScanProgress::default();
        for err in [
            std::io::ErrorKind::PermissionDenied.into(),
            std::io::ErrorKind::NotFound.into(),
            std::io::Error::from_raw_os_error(32),
            std::io::Error::other("read error"),
        ] {
            let mut flags = 0;
            progress.record_error(&mut flags, &err);
            assert_ne!(flags & F_INCOMPLETE, 0);
            assert_eq!(
                flags & F_DENIED != 0,
                err.kind() == std::io::ErrorKind::PermissionDenied
            );
        }
        assert_eq!(
            progress.read_errors(),
            ReadErrors {
                total: 4,
                denied: 1,
                missing: 1,
                busy: 1
            }
        );
    }

    #[test]
    fn failed_directory_open_marks_the_directory_even_without_permission_error() {
        // Simulate a directory disappearing after its parent was enumerated.
        let progress = ScanProgress::default();
        let metadata = fs::metadata(".").unwrap();
        let missing = std::env::current_exe().unwrap().join("missing");
        let node = scan_dir(&progress, &missing, "missing".into(), &metadata, 4096);
        assert_ne!(node.flags & F_INCOMPLETE, 0);
        assert_eq!(node.flags & F_DENIED, 0);
        assert_eq!(progress.read_errors().total, 1);
    }
}

pub fn scan_path(path: &Path, progress: Arc<ScanProgress>) -> ScanResult {
    scan_path_with_options(path, true, progress)
}

pub fn scan_path_with_options(
    path: &Path,
    prefer_mft: bool,
    progress: Arc<ScanProgress>,
) -> ScanResult {
    let started = Instant::now();

    // Fast path: elevated NTFS whole-drive scan via direct $MFT streaming when enabled.
    if prefer_mft {
        if let Some(mft_root) = mft::try_scan_ntfs_mft(path, &progress) {
            return ScanResult::from_root(mft_root, &progress, started, true);
        }
    }

    let md = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            return ScanResult {
                root: None,
                error: Some(format!("无法访问 {}: {e}", path.display())),
                cancelled: false,
                elapsed_ms: started.elapsed().as_millis() as u64,
                used_mft: false,
            };
        }
    };
    if !md.is_dir() {
        return ScanResult {
            root: None,
            error: Some(format!("{} 不是目录", path.display())),
            cancelled: false,
            elapsed_ms: started.elapsed().as_millis() as u64,
            used_mft: false,
        };
    }

    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let pool = match rayon::ThreadPoolBuilder::new()
        .num_threads((cpus * 2).clamp(4, 32))
        .stack_size(16 * 1024 * 1024)
        .build()
    {
        Ok(p) => p,
        Err(e) => {
            return ScanResult {
                root: None,
                error: Some(format!("创建扫描线程池失败: {e}")),
                cancelled: false,
                elapsed_ms: started.elapsed().as_millis() as u64,
                used_mft: false,
            };
        }
    };

    let root_name: Box<str> = path.to_string_lossy().into();
    let cluster = cluster_bytes(path);
    let root = pool.install(|| scan_dir(&progress, path, root_name, &md, cluster));
    ScanResult::from_root(root, &progress, started, false)
}

#[cfg(windows)]
pub(crate) fn cluster_bytes(path: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceW;
    let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
    if !wide.ends_with(&[92]) {
        wide.push(92);
    }
    wide.push(0);
    let (mut sectors, mut bytes, mut free, mut total) = (0, 0, 0, 0);
    if unsafe {
        GetDiskFreeSpaceW(
            wide.as_ptr(),
            &mut sectors,
            &mut bytes,
            &mut free,
            &mut total,
        )
    } != 0
        && sectors != 0
        && bytes != 0
    {
        u64::from(sectors) * u64::from(bytes)
    } else {
        4096
    }
}
#[cfg(not(windows))]
fn cluster_bytes(_: &Path) -> u64 {
    4096
}

fn scan_dir(
    progress: &ScanProgress,
    path: &Path,
    name: Box<str>,
    md: &fs::Metadata,
    cluster: u64,
) -> RawNode {
    let meta = extract_meta(|| path, md, cluster, progress);
    let mut node = RawNode {
        name,
        kind: NodeKind::Dir,
        alloc: 0,
        apparent: 0,
        mtime: meta.mtime,
        ctime: meta.ctime,
        atime: meta.atime,
        flags: meta.flags,
        children: Vec::new(),
    };

    let dir_count = progress.dirs.fetch_add(1, Relaxed);
    if dir_count % 64 == 0 {
        if let Ok(mut cur) = progress.current_path.try_lock() {
            *cur = path.to_string_lossy().into_owned();
        }
    }
    if progress.cancel.load(Relaxed) {
        return node;
    }

    let rd = match fs::read_dir(path) {
        Ok(r) => r,
        Err(e) => {
            progress.record_error(&mut node.flags, &e);
            return node;
        }
    };

    let mut subdirs: Vec<(PathBuf, Box<str>, fs::Metadata)> = Vec::new();
    for entry in rd {
        if progress.cancel.load(Relaxed) {
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                progress.record_error(&mut node.flags, &e);
                continue;
            }
        };
        let child_name: Box<str> = entry.file_name().to_string_lossy().into();
        let emd = match entry.metadata() {
            Ok(meta) => meta,
            Err(e) => {
                progress.record_error(&mut node.flags, &e);
                continue;
            }
        };
        // Most files only need the metadata returned by enumeration. Build a
        // full Windows path only for directory descent or sparse allocation.
        let cmeta = extract_meta(|| entry.path(), &emd, cluster, progress);
        let ft = emd.file_type();

        if ft.is_symlink() || (cmeta.flags & F_REPARSE != 0 && ft.is_dir()) {
            node.children.push(RawNode {
                name: child_name,
                kind: NodeKind::Link,
                alloc: 0,
                apparent: 0,
                mtime: cmeta.mtime,
                ctime: cmeta.ctime,
                atime: cmeta.atime,
                flags: cmeta.flags,
                children: Vec::new(),
            });
            continue;
        }

        if ft.is_dir() {
            subdirs.push((entry.path(), child_name, emd));
            continue;
        }

        let kind = if ft.is_file() {
            NodeKind::File
        } else {
            NodeKind::Other
        };
        node.flags |= cmeta.flags & F_INCOMPLETE;
        progress.files.fetch_add(1, Relaxed);
        progress.bytes.fetch_add(cmeta.alloc, Relaxed);
        node.children.push(RawNode {
            name: child_name,
            kind,
            alloc: cmeta.alloc,
            apparent: cmeta.apparent,
            mtime: cmeta.mtime,
            ctime: cmeta.ctime,
            atime: cmeta.atime,
            flags: cmeta.flags,
            children: Vec::new(),
        });
    }

    if subdirs.len() >= 2 && !progress.cancel.load(Relaxed) {
        let scanned: Vec<RawNode> = subdirs
            .into_par_iter()
            .map(|(p, n, m)| scan_dir(progress, &p, n, &m, cluster))
            .collect();
        node.children.extend(scanned);
    } else {
        for (p, n, m) in subdirs {
            if progress.cancel.load(Relaxed) {
                break;
            }
            node.children.push(scan_dir(progress, &p, n, &m, cluster));
        }
    }

    node
}

struct EntryMeta {
    alloc: u64,
    apparent: u64,
    mtime: i64,
    ctime: i64,
    atime: i64,
    flags: u8,
}

#[cfg(windows)]
pub(crate) fn allocation<P: AsRef<Path>>(
    path: impl FnOnce() -> P,
    attrs: u32,
    apparent: u64,
    cluster: u64,
    progress: &ScanProgress,
    flags: &mut u8,
) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_SPARSE_FILE, GetCompressedFileSizeW,
        INVALID_FILE_SIZE,
    };
    if attrs & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE) != 0 {
        let wide: Vec<_> = path()
            .as_ref()
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut high = 0;
        let low = unsafe {
            windows_sys::Win32::Foundation::SetLastError(0);
            GetCompressedFileSizeW(wide.as_ptr(), &mut high)
        };
        let error = std::io::Error::last_os_error();
        if low != INVALID_FILE_SIZE || error.raw_os_error() == Some(0) {
            return ((high as u64) << 32) | low as u64;
        }
        // The rounded fallback is still useful in the treemap, but a sparse
        // file can appear to grow enormously when only this query failed.
        progress.record_error(flags, &error);
    }
    apparent.div_ceil(cluster).saturating_mul(cluster)
}

#[cfg(windows)]
fn extract_meta<P: AsRef<Path>>(
    path: impl FnOnce() -> P,
    md: &fs::Metadata,
    cluster: u64,
    progress: &ScanProgress,
) -> EntryMeta {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
    };

    const FILETIME_EPOCH_DIFF_SECS: i64 = 11_644_473_600;

    fn ft_to_unix(ft: u64) -> i64 {
        (ft / 10_000_000) as i64 - FILETIME_EPOCH_DIFF_SECS
    }

    let attrs = md.file_attributes();
    let mut flags = 0u8;
    if attrs & FILE_ATTRIBUTE_HIDDEN != 0 {
        flags |= F_HIDDEN;
    }
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        flags |= F_REPARSE;
    }
    let cloud_placeholder = attrs
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0;
    if cloud_placeholder {
        flags |= F_CLOUD_PLACEHOLDER;
    }

    let apparent = if md.is_dir() { 0 } else { md.file_size() };
    let alloc = if md.is_dir() || md.is_symlink() || cloud_placeholder || apparent == 0 {
        0
    } else {
        allocation(path, attrs, apparent, cluster, progress, &mut flags)
    };

    EntryMeta {
        alloc,
        apparent,
        mtime: ft_to_unix(md.last_write_time()),
        ctime: ft_to_unix(md.creation_time()),
        atime: ft_to_unix(md.last_access_time()),
        flags,
    }
}

#[cfg(not(windows))]
fn extract_meta<P: AsRef<Path>>(
    _path: impl FnOnce() -> P,
    md: &fs::Metadata,
    _cluster: u64,
    _progress: &ScanProgress,
) -> EntryMeta {
    let apparent = if md.is_dir() { 0 } else { md.len() };
    EntryMeta {
        alloc: apparent,
        apparent,
        mtime: 0,
        ctime: 0,
        atime: 0,
        flags: 0,
    }
}
