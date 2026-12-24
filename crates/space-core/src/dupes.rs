//! Size grouping, cheap rejection, then full-content XXH3 comparison.
//! A sample is never sufficient to report a duplicate.

use crate::model::{NodeKind, Tree};
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use xxhash_rust::xxh3::{Xxh3, xxh3_128};

const BLOCK: usize = 4096;
const SMALL: u64 = 128 << 10;

#[derive(Clone, Debug)]
pub struct DupCandidate {
    pub node: u32,
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct DuplicateGroup {
    pub size: u64,
    pub nodes: Vec<u32>,
}

impl DuplicateGroup {
    pub fn wasted_bytes(&self) -> u64 {
        self.size
            .saturating_mul(self.nodes.len().saturating_sub(1) as u64)
    }
}

#[derive(Default)]
pub struct DupProgress {
    pub collecting: AtomicBool,
    pub full_files: AtomicU64,
    pub sampled_bytes: AtomicU64,
    pub comparing: AtomicBool,
    pub files_total: AtomicU64,
    pub files_done: AtomicU64,
    pub bytes_total: AtomicU64,
    pub bytes_done: AtomicU64,
    pub unreadable: AtomicU64,
    pub cancel: AtomicBool,
}

pub fn collect_candidates(tree: &Tree, start: u32, min_bytes: u64) -> Vec<DupCandidate> {
    collect_filtered(
        tree,
        tree.subtree(start),
        min_bytes,
        &DupProgress::default(),
        |_| true,
    )
}

/// A caller can prune whole protected branches before grouping, and apply
/// additional path exclusions before any file is opened.
pub fn collect_filtered(
    tree: &Tree,
    ids: impl IntoIterator<Item = u32>,
    min_bytes: u64,
    progress: &DupProgress,
    mut allowed: impl FnMut(&std::path::Path) -> bool,
) -> Vec<DupCandidate> {
    let mut counts: HashMap<u64, u32> = HashMap::new();
    let mut raw = Vec::new();
    for id in ids {
        if progress.cancel.load(Relaxed) {
            return Vec::new();
        }
        let n = &tree.nodes[id as usize];
        if n.kind == NodeKind::File
            && n.apparent >= min_bytes
            && n.flags
                & (crate::model::F_CLOUD_PLACEHOLDER
                    | crate::model::F_REPARSE
                    | crate::model::F_DENIED
                    | crate::scan::F_INCOMPLETE)
                == 0
        {
            *counts.entry(n.apparent).or_default() += 1;
            raw.push(id);
        }
    }

    let mut files: Vec<_> = raw
        .into_iter()
        .take_while(|_| !progress.cancel.load(Relaxed))
        .filter_map(|node| {
            let size = tree.nodes[node as usize].apparent;
            let count = counts.get_mut(&size)?;
            if *count < 2 {
                return None;
            }
            let path = tree.path_of(node);
            if !allowed(&path) {
                *count -= 1;
                return None;
            }
            Some(DupCandidate { node, path, size })
        })
        .collect();
    // A user exclusion may have removed the only other file of this length.
    files.retain(|file| counts[&file.size] > 1);
    files
}

pub fn find_duplicates(
    mut candidates: Vec<DupCandidate>,
    progress: Arc<DupProgress>,
) -> Vec<DuplicateGroup> {
    if candidates.len() < 2 || progress.cancel.load(Relaxed) {
        return Vec::new();
    }
    let spinning = seek_penalty(&candidates[0].path);
    let limit = if spinning { 1 } else { 4 };
    let threads = std::thread::available_parallelism()
        .map_or(2, usize::from)
        .min(limit)
        .min(candidates.len());
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .ok();
    let mut groups = Vec::new();
    for full in [false, true] {
        if candidates.is_empty() || progress.cancel.load(Relaxed) {
            break;
        }
        if full {
            progress.full_files.store(candidates.len() as u64, Relaxed);
            let total = candidates.iter().map(|c| c.size).sum::<u64>();
            let sampled = progress.bytes_done.load(Relaxed);
            progress.sampled_bytes.store(sampled, Relaxed);
            progress.bytes_total.store(sampled + total, Relaxed);
            progress
                .comparing
                .store(true, std::sync::atomic::Ordering::Release);
        } else {
            progress.files_total.store(candidates.len() as u64, Relaxed);
            progress.collecting.store(false, Relaxed);
        }
        let chunk = candidates.len().div_ceil(threads * 4).max(1);
        let hash_chunk = |chunk: &[DupCandidate]| {
            let mut buf = vec![0u8; if full { 512 << 10 } else { SMALL as usize }];
            chunk
                .iter()
                .map(|c| {
                    if progress.cancel.load(Relaxed) {
                        return None;
                    }
                    let result = digest(c, full, spinning, &mut buf, &progress);
                    if result.is_none() && !progress.cancel.load(Relaxed) {
                        progress.unreadable.fetch_add(1, Relaxed);
                    }
                    if !full {
                        progress.files_done.fetch_add(1, Relaxed);
                    }
                    result
                })
                .collect::<Vec<_>>()
        };
        let hashes: Vec<_> = if let Some(pool) = &pool {
            pool.install(|| candidates.par_chunks(chunk).map(hash_chunk).collect())
        } else {
            vec![hash_chunk(&candidates)]
        };
        if progress.cancel.load(Relaxed) {
            return Vec::new();
        }
        // Sort compact keys instead of allocating a Vec for every distinct digest.
        let mut hits: Vec<_> = hashes
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, h)| Some((candidates[i].size, h?, i)))
            .collect();
        hits.sort_unstable();
        let mut remaining = Vec::new();
        for run in hits.chunk_by(|a, b| a.0 == b.0 && a.1 == b.1) {
            if run.len() < 2 {
                continue;
            }
            let size = run[0].0;
            if full || size <= SMALL {
                let nodes = run.iter().map(|&(_, _, i)| candidates[i].node).collect();
                groups.push(DuplicateGroup { size, nodes });
            } else {
                remaining.extend(run.iter().map(|&(_, _, i)| i));
            }
        }
        remaining.sort_unstable();
        let mut indices = remaining.into_iter().peekable();
        let mut i = 0;
        candidates.retain(|_| {
            let keep = indices.next_if_eq(&i).is_some();
            i += 1;
            keep
        });
    }
    if progress.cancel.load(Relaxed) {
        return Vec::new();
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.wasted_bytes()));
    groups
}

fn digest(
    c: &DupCandidate,
    full: bool,
    spinning: bool,
    buf: &mut [u8],
    p: &DupProgress,
) -> Option<u128> {
    let mut f = File::open(&c.path).ok()?;
    if !full && c.size > SMALL {
        // On rotational media avoid the extra seeks. On SSDs reject files
        // with a common header (images, archives, preallocated files) cheaply.
        let mut h = Xxh3::new();
        if spinning {
            let data = &mut buf[..64 << 10];
            f.read_exact(data).ok()?;
            p.bytes_done.fetch_add(data.len() as u64, Relaxed);
            return Some(xxh3_128(data));
        }
        let offsets = [0, (c.size / 2) & !(BLOCK as u64 - 1), c.size - BLOCK as u64];
        for offset in offsets {
            if offset > 0 {
                f.seek(SeekFrom::Start(offset)).ok()?;
            }
            f.read_exact(&mut buf[..BLOCK]).ok()?;
            h.update(&buf[..BLOCK]);
            p.bytes_done.fetch_add(BLOCK as u64, Relaxed);
        }
        return Some(h.digest128());
    }
    if c.size <= SMALL {
        let data = &mut buf[..c.size as usize];
        f.read_exact(data).ok()?;
        p.bytes_done.fetch_add(c.size, Relaxed);
        return (f.read(&mut [0]).ok()? == 0).then(|| xxh3_128(data));
    }
    let mut h = Xxh3::new();
    let mut remaining = c.size;
    while remaining > 0 {
        if p.cancel.load(Relaxed) {
            return None;
        }
        let len = remaining.min(buf.len() as u64) as usize;
        f.read_exact(&mut buf[..len]).ok()?;
        h.update(&buf[..len]);
        remaining -= len as u64;
        p.bytes_done.fetch_add(len as u64, Relaxed);
    }
    (f.read(&mut [0]).ok()? == 0).then(|| h.digest128())
}

#[cfg(windows)]
fn seek_penalty(path: &std::path::Path) -> bool {
    use std::{
        mem::size_of_val,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        path::{Component, Prefix},
    };
    use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::*};
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(disk) | Prefix::VerbatimDisk(disk)) = prefix.kind() else {
        return false;
    };
    let Ok(volume) = File::options()
        .access_mode(0)
        .open(format!(r"\\.\{}:", disk as char))
    else {
        return false;
    };
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut result = DEVICE_SEEK_PENALTY_DESCRIPTOR {
        Version: 0,
        Size: 0,
        IncursSeekPenalty: 0,
    };
    let mut read = 0;
    // Synchronous, read-only property query. All buffers live until return.
    let ok = unsafe {
        DeviceIoControl(
            volume.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast(),
            size_of_val(&query) as u32,
            (&raw mut result).cast(),
            size_of_val(&result) as u32,
            &mut read,
            std::ptr::null_mut(),
        )
    };
    ok != 0 && read as usize >= size_of_val(&result) && result.IncursSeekPenalty != 0
}

#[cfg(not(windows))]
fn seek_penalty(_: &std::path::Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn matching_samples_still_require_the_entire_file_and_current_length() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = Vec::new();
        let size = 1024 * 1024;
        for node in 0..6 {
            let mut data = vec![42u8; size];
            match node {
                2 => data[size / 4] = 7, // differs outside every sample
                3 => data[size - 1] = 7,
                4 => data.push(0), // grew since scan
                5 => data.truncate(100),
                _ => {}
            }
            let path = dir.path().join(format!("{node}.bin"));
            fs::write(&path, data).unwrap();
            files.push(DupCandidate {
                node,
                path,
                size: size as u64,
            });
        }
        let p = Arc::new(DupProgress::default());
        let groups = find_duplicates(files.clone(), p.clone());
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].nodes, [0, 1]);
        assert_eq!(p.unreadable.load(Relaxed), 2);
        assert!(p.full_files.load(Relaxed) >= 3);
        let p = Arc::new(DupProgress::default());
        p.cancel.store(true, Relaxed);
        assert!(find_duplicates(files, p.clone()).is_empty());
        assert_eq!(p.bytes_done.load(Relaxed), 0);
    }

    #[test]
    fn duplicate_finder_detects_identical_files_only() {
        let dir = std::env::temp_dir().join(format!("sc_dupes_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        let c = dir.join("c.bin");
        let payload = vec![0x42u8; 90_000];
        let mut diff = payload.clone();
        diff[80_000] = 0x99; // Same 64 KiB head, different tail!
        fs::write(&a, &payload).unwrap();
        fs::write(&b, &payload).unwrap();
        fs::write(&c, &diff).unwrap();

        let cands = vec![
            DupCandidate {
                node: 1,
                path: a,
                size: 90_000,
            },
            DupCandidate {
                node: 2,
                path: b,
                size: 90_000,
            },
            DupCandidate {
                node: 3,
                path: c,
                size: 90_000,
            },
        ];
        let groups = find_duplicates(cands, Arc::new(DupProgress::default()));
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].nodes.len(), 2);
        assert_eq!(groups[0].wasted_bytes(), 90_000);
    }
}
