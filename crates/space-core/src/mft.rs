//! High-speed NTFS `$MFT` scanner using `ntfs-reader` (elevated Windows mode).
//! Streams MFT records in chunks so memory stays modest even on million-file drives,
//! and naturally deduplicates NTFS hard links (e.g. WinSxS <-> System32) because each
//! MFT file record is visited once.

use crate::model::{F_CLOUD_PLACEHOLDER, F_HIDDEN, NodeKind, is_windows_drive_root};
use crate::scan::{RawNode, ScanProgress};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

#[cfg(windows)]
pub fn try_scan_ntfs_mft(drive_root: &Path, progress: &Arc<ScanProgress>) -> Option<RawNode> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        scan_ntfs_mft_inner(drive_root, progress)
    }));
    result.unwrap_or_default()
}

#[cfg(windows)]
fn scan_ntfs_mft_inner(drive_root: &Path, progress: &Arc<ScanProgress>) -> Option<RawNode> {
    use ntfs_reader::{DefaultPathCache, FileInfo, MftScan, Volume};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN,
    };

    if !is_windows_drive_root(drive_root) || !crate::elevation::is_elevated() {
        return None;
    }

    let letter = drive_root
        .to_string_lossy()
        .chars()
        .next()?
        .to_ascii_uppercase();
    let volume_path = format!(r"\\.\{letter}:");
    let vol = Volume::new(&volume_path).ok()?;
    let mut scan = MftScan::new(vol).ok()?;
    let mut cache = DefaultPathCache::new();

    let cluster = crate::scan::cluster_bytes(drive_root);

    struct FlatBuilderNode {
        name: Box<str>,
        kind: NodeKind,
        alloc: u64,
        apparent: u64,
        mtime: i64,
        ctime: i64,
        atime: i64,
        flags: u8,
        children: Vec<usize>,
    }

    let root_label = format!("{letter}:\\");
    let mut nodes: Vec<FlatBuilderNode> = Vec::with_capacity(65_536);
    nodes.push(FlatBuilderNode {
        name: root_label.clone().into_boxed_str(),
        kind: NodeKind::Dir,
        alloc: 0,
        apparent: 0,
        mtime: 0,
        ctime: 0,
        atime: 0,
        flags: 0,
        children: Vec::new(),
    });
    let mut child_lookup: HashMap<(usize, String), usize> = HashMap::with_capacity(65_536);

    let prefix_with_slash = format!(r"\\.\{letter}:\");
    let prefix_alt = format!(r"\\?\{letter}:\");

    while let Some(chunk) = scan.next_chunk().ok()? {
        if progress.cancel.load(Relaxed) {
            break;
        }
        for file in chunk.files() {
            if progress.cancel.load(Relaxed) {
                break;
            }
            let info = FileInfo::with_cache(&file, &mut cache);
            if info.is_deleted || info.name.is_empty() {
                continue;
            }
            let Some(full_path) = info.path else {
                continue;
            };
            let full_str = full_path.to_string_lossy();
            let rel = full_str
                .strip_prefix(&prefix_with_slash)
                .or_else(|| full_str.strip_prefix(&prefix_alt))
                .unwrap_or(&full_str);
            if rel.is_empty() || rel.starts_with('$') {
                continue;
            }

            let attrs = info.file_attributes;
            let mut flags = 0u8;
            if attrs & FILE_ATTRIBUTE_HIDDEN != 0 {
                flags |= F_HIDDEN;
            }
            let cloud = attrs
                & (FILE_ATTRIBUTE_OFFLINE
                    | FILE_ATTRIBUTE_RECALL_ON_OPEN
                    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
                != 0;
            if cloud {
                flags |= F_CLOUD_PLACEHOLDER;
            }

            let mtime = info.modified.map(|t| t.unix_timestamp()).unwrap_or(0);
            let ctime = info.created.map(|t| t.unix_timestamp()).unwrap_or(mtime);
            let atime = info.accessed.map(|t| t.unix_timestamp()).unwrap_or(mtime);
            let apparent = if info.is_directory { 0 } else { info.size };
            let alloc = if info.is_directory || cloud || apparent == 0 {
                0
            } else {
                crate::scan::allocation(&full_path, attrs, apparent, cluster, progress, &mut flags)
            };

            let mut parent_idx = 0usize;
            let mut seg_iter = rel.split('\\').filter(|s| !s.is_empty()).peekable();
            while let Some(seg) = seg_iter.next() {
                let is_last = seg_iter.peek().is_none();
                if is_last {
                    nodes[parent_idx].flags |= flags & crate::scan::F_INCOMPLETE;
                }
                let key = (parent_idx, seg.to_lowercase());
                if let Some(&existing) = child_lookup.get(&key) {
                    if is_last {
                        let node = &mut nodes[existing];
                        if !info.is_directory {
                            node.kind = NodeKind::File;
                            node.alloc = alloc;
                            node.apparent = apparent;
                        }
                        node.mtime = mtime;
                        node.ctime = ctime;
                        node.atime = atime;
                        node.flags |= flags;
                    }
                    parent_idx = existing;
                } else {
                    let idx = nodes.len();
                    let kind = if !is_last || info.is_directory {
                        NodeKind::Dir
                    } else {
                        NodeKind::File
                    };
                    nodes.push(FlatBuilderNode {
                        name: seg.into(),
                        kind,
                        alloc: if is_last { alloc } else { 0 },
                        apparent: if is_last { apparent } else { 0 },
                        mtime: if is_last { mtime } else { 0 },
                        ctime: if is_last { ctime } else { 0 },
                        atime: if is_last { atime } else { 0 },
                        flags: if is_last { flags } else { 0 },
                        children: Vec::new(),
                    });
                    nodes[parent_idx].children.push(idx);
                    if kind == NodeKind::Dir || !is_last {
                        child_lookup.insert(key, idx);
                    }
                    parent_idx = idx;
                }
            }

            if info.is_directory {
                let d = progress.dirs.fetch_add(1, Relaxed);
                if d % 256 == 0 {
                    if let Ok(mut cur) = progress.current_path.try_lock() {
                        *cur = format!("{letter}:\\{rel}");
                    }
                }
            } else {
                progress.files.fetch_add(1, Relaxed);
                progress.bytes.fetch_add(alloc, Relaxed);
            }
        }
    }

    // Iterative post-order materialization into RawNode (zero recursion, stack-safe).
    let n = nodes.len();
    let mut order = Vec::with_capacity(n);
    let mut stack = vec![0usize];
    while let Some(idx) = stack.pop() {
        order.push(idx);
        for &c in &nodes[idx].children {
            stack.push(c);
        }
    }

    let mut built: Vec<Option<RawNode>> = (0..n).map(|_| None).collect();
    let mut slots: Vec<Option<FlatBuilderNode>> = nodes.into_iter().map(Some).collect();
    for idx in order.into_iter().rev() {
        let Some(node) = slots[idx].take() else {
            continue;
        };
        let mut children = Vec::with_capacity(node.children.len());
        for c in node.children {
            if let Some(child_raw) = built[c].take() {
                children.push(child_raw);
            }
        }
        built[idx] = Some(RawNode {
            name: node.name,
            kind: node.kind,
            alloc: node.alloc,
            apparent: node.apparent,
            mtime: node.mtime,
            ctime: node.ctime,
            atime: node.atime,
            flags: node.flags,
            children,
        });
    }

    built[0].take()
}

#[cfg(not(windows))]
pub fn try_scan_ntfs_mft(_drive_root: &Path, _progress: &Arc<ScanProgress>) -> Option<RawNode> {
    None
}
