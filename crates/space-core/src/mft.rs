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

    let root_label = format!("{letter}:\\");
    let mut nodes: Vec<(usize, RawNode)> = Vec::with_capacity(65_536);
    nodes.push((
        0,
        RawNode {
            name: root_label.clone().into_boxed_str(),
            kind: NodeKind::Dir,
            alloc: 0,
            apparent: 0,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children: Vec::new(),
        },
    ));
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
                crate::scan::allocation(
                    || full_path.as_path(),
                    attrs,
                    apparent,
                    cluster,
                    progress,
                    &mut flags,
                )
            };

            let mut parent_idx = 0usize;
            let mut seg_iter = rel.split('\\').filter(|s| !s.is_empty()).peekable();
            while let Some(seg) = seg_iter.next() {
                let is_last = seg_iter.peek().is_none();
                if is_last {
                    nodes[parent_idx].1.flags |= flags & crate::scan::F_INCOMPLETE;
                }
                let key = (parent_idx, seg.to_lowercase());
                if let Some(&existing) = child_lookup.get(&key) {
                    if is_last {
                        let node = &mut nodes[existing].1;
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
                    nodes.push((
                        parent_idx,
                        RawNode {
                            name: seg.into(),
                            kind,
                            alloc: if is_last { alloc } else { 0 },
                            apparent: if is_last { apparent } else { 0 },
                            mtime: if is_last { mtime } else { 0 },
                            ctime: if is_last { ctime } else { 0 },
                            atime: if is_last { atime } else { 0 },
                            flags: if is_last { flags } else { 0 },
                            children: Vec::new(),
                        },
                    ));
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

    drop(child_lookup);
    drop(cache);
    assemble(nodes)
}

// Every prefix is inserted before its children, including placeholder dirs.
// Move completed subtrees straight into the parent without two extra arenas.
#[cfg(any(windows, test))]
fn assemble(mut nodes: Vec<(usize, RawNode)>) -> Option<RawNode> {
    while let Some((parent, mut node)) = nodes.pop() {
        node.children.reverse();
        if nodes.is_empty() {
            return Some(node);
        }
        nodes.get_mut(parent)?.1.children.push(node);
    }
    None
}

#[cfg(not(windows))]
pub fn try_scan_ntfs_mft(_drive_root: &Path, _progress: &Arc<ScanProgress>) -> Option<RawNode> {
    None
}

#[test]
fn interleaved_mft_records_keep_original_sibling_order() {
    let record = |parent, name: &str| {
        (
            parent,
            RawNode {
                name: name.into(),
                kind: NodeKind::Dir,
                alloc: 0,
                apparent: 0,
                mtime: 0,
                ctime: 0,
                atime: 0,
                flags: 0,
                children: vec![],
            },
        )
    };
    let root = assemble(vec![
        record(0, "root"),
        record(0, "first"),
        record(0, "second"),
        record(1, "a"),
        record(2, "b"),
        record(1, "c"),
    ])
    .unwrap();
    assert_eq!(&*root.children[0].name, "first");
    assert_eq!(&*root.children[0].children[0].name, "a");
    assert_eq!(&*root.children[0].children[1].name, "c");
    assert_eq!(&*root.children[1].children[0].name, "b");
}
