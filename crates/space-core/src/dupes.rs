//! Three-stage low-I/O duplicate file finder using xxHash3 (XXH3).
//! Stage 1: Group regular files by byte length (zero file I/O).
//! Stage 2: Hash only the first 64 KiB (`xxh3_64`).
//! Stage 3: Stream full file contents (`xxh3_128`) only for remaining collisions.

use crate::model::{NodeKind, Tree};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use xxhash_rust::xxh3::{Xxh3, xxh3_64};

const HEAD_BYTES: usize = 64 * 1024;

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
    pub comparing: AtomicBool,
    pub files_total: AtomicU64,
    pub files_done: AtomicU64,
    pub bytes_total: AtomicU64,
    pub bytes_done: AtomicU64,
    pub unreadable: AtomicU64,
    pub cancel: AtomicBool,
}

pub fn collect_candidates(tree: &Tree, start: u32, min_bytes: u64) -> Vec<DupCandidate> {
    let mut raw: Vec<(u32, u64)> = Vec::new();
    let mut stack = vec![start];
    while let Some(id) = stack.pop() {
        let n = &tree.nodes[id as usize];
        if n.is_dir() {
            stack.extend_from_slice(&n.children);
        } else if n.kind == NodeKind::File
            && n.apparent >= min_bytes
            && n.flags & (crate::model::F_CLOUD_PLACEHOLDER | crate::model::F_REPARSE) == 0
        {
            raw.push((id, n.apparent));
        }
    }

    let mut counts: HashMap<u64, u32> = HashMap::new();
    for &(_, s) in &raw {
        *counts.entry(s).or_default() += 1;
    }

    raw.into_iter()
        .filter(|(_, s)| counts[s] > 1)
        .map(|(node, size)| DupCandidate {
            node,
            path: tree.path_of(node),
            size,
        })
        .collect()
}

pub fn find_duplicates(
    candidates: Vec<DupCandidate>,
    progress: Arc<DupProgress>,
) -> Vec<DuplicateGroup> {
    progress.files_total.store(candidates.len() as u64, Relaxed);
    progress
        .bytes_total
        .store(candidates.iter().map(|c| c.size).sum(), Relaxed);

    // Stage 2: 64 KiB head hash
    let mut head_groups: HashMap<(u64, u64), Vec<usize>> = HashMap::new();
    let mut head_buf = Vec::with_capacity(HEAD_BYTES);
    for (idx, cand) in candidates.iter().enumerate() {
        if progress.cancel.load(Relaxed) {
            return Vec::new();
        }
        match hash_head(&cand.path, &mut head_buf) {
            Some(h) => head_groups.entry((cand.size, h)).or_default().push(idx),
            None => {
                progress.unreadable.fetch_add(1, Relaxed);
            }
        }
        progress.files_done.fetch_add(1, Relaxed);
        progress
            .bytes_done
            .fetch_add(cand.size.min(HEAD_BYTES as u64), Relaxed);
    }

    // Stage 3: Full 128-bit content hash for files larger than HEAD_BYTES
    let mut remaining: Vec<Vec<usize>> =
        head_groups.into_values().filter(|g| g.len() > 1).collect();
    remaining.sort_by_key(|g| std::cmp::Reverse(candidates[g[0]].size));

    let still: u64 = remaining
        .iter()
        .flatten()
        .map(|&i| candidates[i].size.saturating_sub(HEAD_BYTES as u64))
        .sum();
    progress
        .bytes_total
        .store(progress.bytes_done.load(Relaxed) + still, Relaxed);
    progress.comparing.store(true, Relaxed);

    let mut groups = Vec::new();
    let mut stream_buf = vec![0u8; 1 << 20];
    for g in remaining {
        let size = candidates[g[0]].size;
        if size <= HEAD_BYTES as u64 {
            groups.push(DuplicateGroup {
                size,
                nodes: g.into_iter().map(|i| candidates[i].node).collect(),
            });
            continue;
        }
        let mut full: HashMap<u128, Vec<u32>> = HashMap::new();
        for i in g {
            if progress.cancel.load(Relaxed) {
                return Vec::new();
            }
            if let Some(digest) = hash_full(&candidates[i].path, &progress, &mut stream_buf) {
                full.entry(digest).or_default().push(candidates[i].node);
            } else {
                progress.unreadable.fetch_add(1, Relaxed);
            }
        }
        for nodes in full.into_values() {
            if nodes.len() > 1 {
                groups.push(DuplicateGroup { size, nodes });
            }
        }
    }

    groups.sort_by_key(|g| std::cmp::Reverse(g.wasted_bytes()));
    groups
}

fn hash_head(path: &PathBuf, buf: &mut Vec<u8>) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    buf.clear();
    f.by_ref().take(HEAD_BYTES as u64).read_to_end(buf).ok()?;
    Some(xxh3_64(buf))
}

fn hash_full(path: &PathBuf, progress: &DupProgress, buf: &mut [u8]) -> Option<u128> {
    let mut f = File::open(path).ok()?;
    let mut h = Xxh3::new();
    let mut read_total = 0u64;
    loop {
        if progress.cancel.load(Relaxed) {
            return None;
        }
        let n = f.read(buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        let before = read_total;
        read_total += n as u64;
        progress.bytes_done.fetch_add(
            read_total.saturating_sub(HEAD_BYTES as u64) - before.saturating_sub(HEAD_BYTES as u64),
            Relaxed,
        );
    }
    Some(h.digest128())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
