//! Lightweight scan history snapshots for tracking folder growth over time.

use crate::elevation::app_data_dir;
use crate::model::{Tree, Values};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use xxhash_rust::xxh3::xxh3_64;

const MAGIC: &[u8; 6] = b"SCHIS1";
const KEEP_LIMIT: usize = 10;
const MIN_STORED_SIZE: u64 = 1 << 20; // 1 MiB
const ALWAYS_DEPTH: usize = 2;
const NOISE_THRESHOLD: i64 = 64 * 1024; // 64 KiB

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub file: PathBuf,
    pub time: i64,
}

#[derive(Clone, Debug)]
pub struct HistorySnapshot {
    pub time: i64,
    pub elevated: bool,
    pub sizes: HashMap<String, u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FolderChange {
    pub rel_path: String,
    pub node_id: Option<u32>,
    pub now_bytes: u64,
    pub before_bytes: u64,
    pub delta_bytes: i64,
}

pub fn history_dir() -> PathBuf {
    app_data_dir().join("history")
}

fn root_key(root: &Path) -> String {
    let norm = root.to_string_lossy().to_lowercase();
    format!("{:016x}", xxh3_64(norm.as_bytes()))
}

pub fn capture_snapshot(tree: &Tree, vals: &Values, time: i64, elevated: bool) -> HistorySnapshot {
    let mut sizes = HashMap::new();
    let mut stack: Vec<(u32, String, usize)> = vec![(tree.root, String::new(), 0)];
    while let Some((id, rel, depth)) = stack.pop() {
        let size = vals.size[id as usize];
        if depth > ALWAYS_DEPTH && size < MIN_STORED_SIZE {
            continue;
        }
        for &c in &tree.nodes[id as usize].children {
            let child = &tree.nodes[c as usize];
            if child.is_dir() {
                let next = if rel.is_empty() {
                    child.name.to_string()
                } else {
                    format!("{rel}/{}", child.name)
                };
                stack.push((c, next, depth + 1));
            }
        }
        sizes.insert(rel, size);
    }
    HistorySnapshot {
        time,
        elevated,
        sizes,
    }
}

pub fn save_snapshot(root: &Path, snap: &HistorySnapshot) -> io::Result<PathBuf> {
    let dir = history_dir();
    fs::create_dir_all(&dir)?;
    let key = root_key(root);
    let final_path = dir.join(format!("{key}-{}.bin", snap.time));
    let tmp_path = dir.join(format!("{key}-{}.tmp", snap.time));

    let mut buf = Vec::with_capacity(snap.sizes.len() * 40 + 64);
    write_snapshot(&mut buf, root, snap)?;
    fs::write(&tmp_path, &buf)?;
    let _ = fs::remove_file(&final_path);
    fs::rename(&tmp_path, &final_path)?;

    // Prune older snapshots beyond KEEP_LIMIT.
    let mut entries = list_snapshots(root);
    if entries.len() > KEEP_LIMIT {
        for old in entries.drain(KEEP_LIMIT..) {
            let _ = fs::remove_file(old.file);
        }
    }
    Ok(final_path)
}

pub fn list_snapshots(root: &Path) -> Vec<HistoryEntry> {
    let prefix = format!("{}-", root_key(root));
    let mut list: Vec<HistoryEntry> = fs::read_dir(history_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let ts: i64 = name.strip_prefix(&prefix)?.strip_suffix(".bin")?.parse().ok()?;
            Some(HistoryEntry {
                file: e.path(),
                time: ts,
            })
        })
        .collect();
    list.sort_by_key(|e| std::cmp::Reverse(e.time));
    list
}

pub fn load_snapshot(file: &Path) -> io::Result<HistorySnapshot> {
    let data = fs::read(file)?;
    read_snapshot(&data)
}

fn write_snapshot(w: &mut impl Write, root: &Path, s: &HistorySnapshot) -> io::Result<()> {
    w.write_all(MAGIC)?;
    w.write_all(&s.time.to_le_bytes())?;
    w.write_all(&[s.elevated as u8])?;
    let r = root.to_string_lossy();
    let rb = r.as_bytes();
    w.write_all(&(rb.len() as u32).to_le_bytes())?;
    w.write_all(rb)?;
    w.write_all(&(s.sizes.len() as u32).to_le_bytes())?;
    for (p, &size) in &s.sizes {
        let pb = p.as_bytes();
        w.write_all(&(pb.len() as u32).to_le_bytes())?;
        w.write_all(pb)?;
        w.write_all(&size.to_le_bytes())?;
    }
    Ok(())
}

fn read_snapshot(mut data: &[u8]) -> io::Result<HistorySnapshot> {
    fn take<const N: usize>(r: &mut &[u8]) -> io::Result<[u8; N]> {
        let mut b = [0u8; N];
        r.read_exact(&mut b)?;
        Ok(b)
    }
    fn bad() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, "invalid SpaceCleaner snapshot")
    }

    if &take::<6>(&mut data)? != MAGIC {
        return Err(bad());
    }
    let time = i64::from_le_bytes(take(&mut data)?);
    let elevated = take::<1>(&mut data)?[0] != 0;
    let rlen = u32::from_le_bytes(take(&mut data)?) as usize;
    if rlen > data.len() {
        return Err(bad());
    }
    data = &data[rlen..];
    let count = u32::from_le_bytes(take(&mut data)?) as usize;
    let mut sizes = HashMap::with_capacity(count.min(1 << 20));
    for _ in 0..count {
        let plen = u32::from_le_bytes(take(&mut data)?) as usize;
        if plen > data.len() {
            return Err(bad());
        }
        let p = String::from_utf8_lossy(&data[..plen]).into_owned();
        data = &data[plen..];
        let size = u64::from_le_bytes(take(&mut data)?);
        sizes.insert(p, size);
    }
    Ok(HistorySnapshot {
        time,
        elevated,
        sizes,
    })
}

pub fn compute_changes(tree: &Tree, vals: &Values, before: &HistorySnapshot) -> Vec<FolderChange> {
    let mut current_map: HashMap<String, (u32, u64)> = HashMap::new();
    let mut stack: Vec<(u32, String, usize)> = vec![(tree.root, String::new(), 0)];
    while let Some((id, rel, depth)) = stack.pop() {
        let size = vals.size[id as usize];
        if depth > ALWAYS_DEPTH && size < MIN_STORED_SIZE {
            continue;
        }
        if !rel.is_empty() {
            current_map.insert(rel.clone(), (id, size));
        }
        for &c in &tree.nodes[id as usize].children {
            let child = &tree.nodes[c as usize];
            if child.is_dir() {
                let next = if rel.is_empty() {
                    child.name.to_string()
                } else {
                    format!("{rel}/{}", child.name)
                };
                stack.push((c, next, depth + 1));
            }
        }
    }

    let mut out = Vec::new();
    for (rel, (id, now_bytes)) in &current_map {
        let before_bytes = before.sizes.get(rel).copied().unwrap_or(0);
        let delta = *now_bytes as i64 - before_bytes as i64;
        if delta.abs() >= NOISE_THRESHOLD {
            out.push(FolderChange {
                rel_path: rel.clone(),
                node_id: Some(*id),
                now_bytes: *now_bytes,
                before_bytes,
                delta_bytes: delta,
            });
        }
    }
    for (rel, &before_bytes) in &before.sizes {
        if rel.is_empty() || current_map.contains_key(rel) {
            continue;
        }
        let delta = -(before_bytes as i64);
        if delta.abs() >= NOISE_THRESHOLD {
            out.push(FolderChange {
                rel_path: rel.clone(),
                node_id: None,
                now_bytes: 0,
                before_bytes,
                delta_bytes: delta,
            });
        }
    }

    out.sort_by(|a, b| b.delta_bytes.cmp(&a.delta_bytes));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_binary_roundtrip() {
        let mut sizes = HashMap::new();
        sizes.insert("".into(), 10_000_000);
        sizes.insert("Users/Alice/Downloads".into(), 4_500_000);
        let snap = HistorySnapshot {
            time: 1_700_000_000,
            elevated: true,
            sizes,
        };
        let mut buf = Vec::new();
        write_snapshot(&mut buf, Path::new(r"C:\"), &snap).unwrap();
        let restored = read_snapshot(&buf).unwrap();
        assert_eq!(restored.time, snap.time);
        assert_eq!(restored.elevated, true);
        assert_eq!(restored.sizes.get("Users/Alice/Downloads"), Some(&4_500_000));
    }
}
