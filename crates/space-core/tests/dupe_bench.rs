//! Run with cargo test --release -p space-core --test dupe_bench -- --ignored --nocapture
use space_core::dupes::{DupCandidate, DupProgress, find_duplicates};
use std::{
    fs,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Instant,
};

#[test]
#[ignore = "creates disposable files and measures local file I/O"]
fn same_size_workloads() {
    for (name, count, len, offset) in [
        ("small unique", 2048, 96 << 10, 0),
        ("shared headers", 96, 4 << 20, (4 << 20) - 4),
        ("duplicate pairs", 128, 1 << 20, 0),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut data = vec![42u8; len];
        let mut files = vec![];
        for node in 0u32..count {
            let key = if name == "duplicate pairs" {
                node / 2
            } else {
                node
            };
            data[offset..offset + 4].copy_from_slice(&key.to_le_bytes());
            let path = dir.path().join(format!("{node}.bin"));
            fs::write(&path, &data).unwrap();
            files.push(DupCandidate {
                node,
                path,
                size: len as u64,
            });
        }
        let mut runs = Vec::new();
        for _ in 0..5 {
            let input = files.clone();
            let progress = Arc::new(DupProgress::default());
            let start = Instant::now();
            let groups = find_duplicates(input, progress.clone());
            runs.push((start.elapsed(), progress.bytes_done.load(Relaxed)));
            assert_eq!(groups.len(), if name == "duplicate pairs" { 64 } else { 0 });
            assert_eq!(progress.unreadable.load(Relaxed), 0);
        }
        runs.sort();
        println!(
            "{name}: {count} files, median {:?}, reported bytes {}",
            runs[2].0, runs[2].1
        );
    }
}
