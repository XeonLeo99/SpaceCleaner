//! Lightweight scan history snapshots for tracking folder growth over time.

use crate::elevation::{app_data_dir, is_elevated};
use crate::model::{F_DENIED, Tree, Values};
use crate::scan::F_INCOMPLETE;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use xxhash_rust::xxh3::xxh3_64;

const LEGACY_MAGIC: &[u8; 6] = b"SCHIS1";
const MAGIC: &[u8; 6] = b"SCHIS2";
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
    /// Unreliable subtrees, relative to the scan root, with `/` separators.
    /// An empty path means the entire scan is unusable for comparison.
    pub incomplete: Vec<String>,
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

// Read flags independently of the size-pruned walk: even an empty directory
// several levels below a tiny parent may hide a formerly very large subtree.
fn incomplete_paths(tree: &Tree) -> Vec<String> {
    const FAILED: u8 = F_DENIED | F_INCOMPLETE;
    if tree
        .nodes
        .get(tree.root as usize)
        .is_none_or(|n| !n.is_dir() || n.flags & FAILED != 0)
    {
        return vec![String::new()];
    }
    let mut paths = Vec::new();
    'node: for node in &tree.nodes {
        if node.flags & FAILED == 0 || !node.is_dir() {
            continue;
        }
        let mut parts = vec![node.name.as_ref()];
        let mut parent = node.parent;
        while parent != tree.root {
            let ancestor = &tree.nodes[parent as usize];
            if ancestor.flags & FAILED != 0 {
                continue 'node;
            }
            parts.push(&ancestor.name);
            parent = ancestor.parent;
        }
        parts.reverse();
        paths.push(parts.join("/"));
    }
    paths
}

// Reuse a single path buffer and keep only node IDs and offsets on the stack.
// Returning false prunes a subtree, including all its files.
fn walk_dirs(tree: &Tree, mut visit: impl FnMut(u32, &str, usize) -> bool) {
    let mut rel = String::new();
    let mut stack = vec![(tree.root, 0, 0)];
    while let Some((id, parent_len, depth)) = stack.pop() {
        let node = &tree.nodes[id as usize];
        rel.truncate(parent_len);
        if depth > 0 {
            if parent_len > 0 {
                rel.push('/');
            }
            rel.push_str(&node.name);
        }
        if visit(id, &rel, depth) {
            for &child in &node.children {
                if tree.nodes[child as usize].is_dir() {
                    stack.push((child, rel.len(), depth + 1));
                }
            }
        }
    }
}

pub fn capture_snapshot(tree: &Tree, vals: &Values, time: i64, elevated: bool) -> HistorySnapshot {
    let mut sizes = HashMap::new();
    let incomplete = if vals.size.len() == tree.nodes.len() {
        incomplete_paths(tree)
    } else {
        vec![String::new()]
    };
    if !incomplete.iter().any(String::is_empty) {
        walk_dirs(tree, |id, rel, depth| {
            let size = vals.size[id as usize];
            if depth > ALWAYS_DEPTH && size < MIN_STORED_SIZE {
                return false;
            }
            sizes.insert(rel.to_owned(), size);
            true
        });
    }
    HistorySnapshot {
        time,
        elevated,
        sizes,
        incomplete,
    }
}

struct Exclusions {
    roots: HashSet<String>,
    ancestors: HashSet<String>,
}

fn parents(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(i, _)| &path[..i])
}

impl Exclusions {
    fn for_comparison(tree: &Tree, previous: &HistorySnapshot) -> Self {
        // A change of privilege can change both visibility and the scanner
        // (MFT vs directory enumeration), even without explicit read errors.
        if previous.elevated != is_elevated() || !previous.sizes.contains_key("") {
            return Self {
                roots: HashSet::from([String::new()]),
                ancestors: HashSet::new(),
            };
        }
        let mut paths: Vec<_> = incomplete_paths(tree)
            .iter()
            .chain(&previous.incomplete)
            .map(|p| p.to_lowercase())
            .collect();
        paths.sort_unstable_by_key(String::len);
        let mut roots = HashSet::new();
        for path in paths {
            if path.is_empty() {
                roots.insert(path);
                break;
            }
            if parents(&path).any(|p| roots.contains(p)) {
                continue;
            }
            roots.insert(path);
        }
        let ancestors = roots
            .iter()
            .flat_map(|p| parents(p))
            .map(str::to_owned)
            .collect();
        Self { roots, ancestors }
    }
}

/// Number of disjoint excluded subtrees across both scans. Ancestor totals
/// affected by these subtrees are also skipped, but aren't counted again.
pub fn comparison_exclusions(tree: &Tree, previous: &HistorySnapshot) -> usize {
    Exclusions::for_comparison(tree, previous).roots.len()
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
            let ts: i64 = name
                .strip_prefix(&prefix)?
                .strip_suffix(".bin")?
                .parse()
                .ok()?;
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
    w.write_all(&(s.incomplete.len() as u32).to_le_bytes())?;
    for p in &s.incomplete {
        w.write_all(&(p.len() as u32).to_le_bytes())?;
        w.write_all(p.as_bytes())?;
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

    fn path(data: &mut &[u8]) -> io::Result<String> {
        let len = u32::from_le_bytes(take(data)?) as usize;
        let (bytes, rest) = data.split_at_checked(len).ok_or_else(bad)?;
        *data = rest;
        Ok(std::str::from_utf8(bytes).map_err(|_| bad())?.to_owned())
    }

    let magic = take::<6>(&mut data)?;
    if &magic != MAGIC && &magic != LEGACY_MAGIC {
        return Err(bad());
    }
    let time = i64::from_le_bytes(take(&mut data)?);
    let elevated = match take::<1>(&mut data)?[0] {
        0 => false,
        1 => true,
        _ => return Err(bad()),
    };
    let _root = path(&mut data)?;
    let count = u32::from_le_bytes(take(&mut data)?) as usize;
    let mut sizes = HashMap::with_capacity(count.min(data.len() / 12));
    for _ in 0..count {
        let p = path(&mut data)?;
        let size = u64::from_le_bytes(take(&mut data)?);
        sizes.insert(p, size);
    }
    // Only complete scans were saved in v1. In v2 the section is mandatory:
    // a truncated list must never silently turn a partial scan into a full one.
    let mut incomplete = Vec::new();
    if &magic == MAGIC {
        let count = u32::from_le_bytes(take(&mut data)?);
        for _ in 0..count {
            incomplete.push(path(&mut data)?);
        }
    }
    if !data.is_empty() {
        return Err(bad());
    }
    Ok(HistorySnapshot {
        time,
        elevated,
        sizes,
        incomplete,
    })
}

pub fn compute_changes(tree: &Tree, vals: &Values, before: &HistorySnapshot) -> Vec<FolderChange> {
    let excluded = Exclusions::for_comparison(tree, before);
    if excluded.roots.contains("") || vals.size.len() != tree.nodes.len() {
        return Vec::new();
    }

    // Only index the bounded snapshot, not every directory on the drive. Use
    // Windows path casing for matching, but retain display names in the UI.
    let mut remaining: HashMap<_, _> = before
        .sizes
        .iter()
        .map(|(path, &size)| (path.to_lowercase(), (path, size)))
        .collect();
    let mut out = Vec::new();
    let mut record = |rel: &str, node_id, now_bytes: u64, before_bytes: u64| {
        let delta = i128::from(now_bytes) - i128::from(before_bytes);
        if delta.abs() >= i128::from(NOISE_THRESHOLD) {
            out.push(FolderChange {
                rel_path: rel.to_owned(),
                node_id,
                now_bytes,
                before_bytes,
                delta_bytes: delta.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
            });
        }
    };
    // The walk is depth-first, so each deeper entry belongs to the most
    // recently visited directory at ALWAYS_DEPTH.
    let mut shallow_was_empty = false;
    walk_dirs(tree, |id, rel, depth| {
        if depth == 0 {
            return true;
        }
        let key = rel.to_lowercase();
        if excluded.roots.contains(&key) {
            return false;
        }
        let old = remaining.remove(&key).map(|(_, size)| size);
        let now = vals.size[id as usize];
        // Descendants of a stored folder may also have been stored. Even
        // after shrinking below the cutoff, keep looking for all of them.
        if depth > ALWAYS_DEPTH && now < MIN_STORED_SIZE && old.is_none() {
            return false;
        }
        if depth == ALWAYS_DEPTH {
            shallow_was_empty = old.unwrap_or(0) == 0;
        }
        // Missing deep baselines may simply have been below the cutoff. Only
        // infer zero when the nearest always-stored ancestor proves it.
        if !excluded.ancestors.contains(&key)
            && (old.is_some() || depth <= ALWAYS_DEPTH || shallow_was_empty)
        {
            record(rel, Some(id), now, old.unwrap_or(0));
        }
        true
    });
    for (key, (rel, size)) in remaining {
        if !key.is_empty()
            && !excluded.ancestors.contains(&key)
            && !excluded.roots.contains(&key)
            && !parents(&key).any(|p| excluded.roots.contains(p))
        {
            record(rel, None, 0, size);
        }
    }

    out.sort_by(|a, b| b.delta_bytes.cmp(&a.delta_bytes));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::Filter;
    use crate::model::{NodeKind, SizeMode};
    use crate::scan::RawNode;

    fn dir(name: &str, children: Vec<RawNode>) -> RawNode {
        RawNode {
            name: name.into(),
            kind: NodeKind::Dir,
            alloc: 0,
            apparent: 0,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children,
        }
    }

    fn folder(name: &str, bytes: u64) -> RawNode {
        let file = RawNode {
            kind: NodeKind::File,
            alloc: bytes,
            apparent: bytes,
            ..dir("file", vec![])
        };
        dir(name, vec![file])
    }

    fn scan(root: RawNode) -> (Tree, Values) {
        let tree = Tree::from_scan(root, PathBuf::from(r"C:\test_virtual_nonexistent"));
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        (tree, vals)
    }

    fn snapshot(tree: &Tree, vals: &Values) -> HistorySnapshot {
        capture_snapshot(tree, vals, 1, is_elevated())
    }

    #[test]
    fn snapshot_binary_roundtrip() {
        let mut sizes = HashMap::new();
        sizes.insert("".into(), 10_000_000);
        sizes.insert("Users/Alice/Downloads".into(), 4_500_000);
        let snap = HistorySnapshot {
            time: 1_700_000_000,
            elevated: true,
            sizes,
            incomplete: vec!["Users/Alice/私有".into()],
        };
        let mut buf = Vec::new();
        write_snapshot(&mut buf, Path::new(r"C:\"), &snap).unwrap();
        let restored = read_snapshot(&buf).unwrap();
        assert_eq!(restored.time, snap.time);
        assert!(restored.elevated);
        assert_eq!(restored.sizes, snap.sizes);
        assert_eq!(restored.incomplete, snap.incomplete);
        assert!(read_snapshot(&buf[..buf.len() - 1]).is_err());
    }

    #[test]
    fn legacy_snapshot_has_no_exclusions() {
        let bytes =
            b"SCHIS1\x01\0\0\0\0\0\0\0\x00\x03\0\0\0C:\\\x01\0\0\0\0\0\0\0\x2a\0\0\0\0\0\0\0";
        let old = read_snapshot(bytes).unwrap();
        assert_eq!(old.sizes[""], 42);
        assert!(old.incomplete.is_empty());
    }

    #[test]
    fn skips_both_scans_failed_subtrees_and_ancestors_but_not_similar_names() {
        let mut denied = dir("Private", vec![]);
        denied.flags = F_DENIED;
        let (old, vals) = scan(dir(
            "root",
            vec![dir(
                "Users",
                vec![
                    denied,
                    folder("Private2", 100_000),
                    dir("Busy", vec![folder("Old", 5_000_000)]),
                ],
            )],
        ));
        let before = snapshot(&old, &vals);
        assert_eq!(before.incomplete, ["Users/Private"]);

        let mut failed = dir("Busy", vec![folder("New", 9_000_000)]);
        failed.flags = F_INCOMPLETE;
        let (new, vals) = scan(dir(
            "root",
            vec![dir(
                "USERS",
                vec![
                    dir("private", vec![folder("New", 3_000_000)]),
                    folder("Private2", 300_000),
                    failed,
                ],
            )],
        ));
        assert_eq!(comparison_exclusions(&new, &before), 2);
        let changes = compute_changes(&new, &vals, &before);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].rel_path, "USERS/Private2");
        assert_eq!(changes[0].delta_bytes, 200_000);
    }

    #[test]
    fn failures_below_storage_cutoff_are_preserved_and_collapsed() {
        let nested = |leaf| {
            dir(
                "root",
                vec![dir("a", vec![dir("b", vec![dir("c", vec![leaf])])])],
            )
        };
        let mut denied = dir("d", vec![]);
        denied.flags = F_DENIED;
        let (partial, pv) = scan(nested(denied));
        let mut before = snapshot(&partial, &pv);
        assert!(!before.sizes.contains_key("a/b/c"));
        assert_eq!(before.incomplete, ["a/b/c/d"]);
        let (full, fv) = scan(nested(folder("d", 9_000_000)));
        assert!(compute_changes(&full, &fv, &before).is_empty());
        assert!(compute_changes(&partial, &pv, &snapshot(&full, &fv)).is_empty());
        before
            .incomplete
            .extend(["A/b/C".to_owned(), "a/B/c".to_owned()]);
        assert_eq!(comparison_exclusions(&partial, &before), 1);
    }

    #[test]
    fn threshold_crossing_is_not_a_deletion_or_a_zero_baseline() {
        let nested = |bytes| {
            dir(
                "root",
                vec![dir(
                    "a",
                    vec![dir("b", vec![dir("c", vec![folder("d", bytes)])])],
                )],
            )
        };
        let (big, bv) = scan(nested(3_000_000));
        let (small, sv) = scan(nested(500_000));
        let shrunk = compute_changes(&small, &sv, &snapshot(&big, &bv));
        assert_eq!(shrunk.len(), 4);
        assert!(
            shrunk.iter().all(|c| c.node_id.is_some()
                && c.now_bytes == 500_000
                && c.delta_bytes == -2_500_000)
        );
        let grown = compute_changes(&big, &bv, &snapshot(&small, &sv));
        assert_eq!(grown.len(), 2);
        assert!(grown.iter().all(|c| c.before_bytes == 500_000));
    }

    #[test]
    fn complete_scan_reports_real_additions_and_removals_in_order() {
        let (old, ov) = scan(dir(
            "root",
            vec![folder("old", 2_000_000), folder("tiny", 1000)],
        ));
        let (new, nv) = scan(dir("root", vec![folder("new", 3_000_000)]));
        let before = snapshot(&old, &ov);
        assert_eq!(comparison_exclusions(&new, &before), 0);
        let changes = compute_changes(&new, &nv, &before);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].delta_bytes, 3_000_000);
        assert!(changes[0].node_id.is_some());
        assert_eq!(changes[1].delta_bytes, -2_000_000);
        assert_eq!(changes[1].node_id, None);
    }

    #[test]
    fn root_error_mismatched_privilege_or_missing_values_prevents_comparison() {
        let (full, fv) = scan(dir("root", vec![folder("visible", 2_000_000)]));
        let mut denied = dir("root", vec![]);
        denied.flags = F_INCOMPLETE;
        let (failed, bad) = scan(denied);
        let partial = snapshot(&failed, &bad);
        assert_eq!(partial.incomplete, [""]);
        assert_eq!(comparison_exclusions(&full, &partial), 1);
        assert!(compute_changes(&full, &fv, &partial).is_empty());
        let mut previous = snapshot(&full, &fv);
        assert!(compute_changes(&failed, &bad, &previous).is_empty());
        assert_eq!(snapshot(&full, &bad).incomplete, [""]);
        assert!(compute_changes(&full, &bad, &previous).is_empty());
        previous.elevated = !previous.elevated;
        let (empty, ev) = scan(dir("root", vec![]));
        assert_eq!(comparison_exclusions(&empty, &previous), 1);
        assert!(compute_changes(&empty, &ev, &previous).is_empty());
    }
}
