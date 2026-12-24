use super::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

// Never resolve the application's history directory or change process-wide env.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "sc-history-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn snapshot(time: i64, bytes: u64) -> HistorySnapshot {
    HistorySnapshot {
        time,
        elevated: false,
        sizes: HashMap::from([(String::new(), bytes)]),
        incomplete: vec![],
    }
}

#[test]
fn packed_history_roundtrips_and_corruption_falls_back_to_prior_baseline() {
    let dir = Sandbox::new();
    let root = Path::new(r"C:\scope");
    save_in(&dir.0, root, &snapshot(1, 777)).unwrap();
    let mut snap = snapshot(2, 10000);
    for i in 0..500 {
        snap.sizes
            .insert(format!("应用程序/同一前缀/缓存/文件夹-{i}"), i * 1024);
    }
    snap.incomplete.push("未读取/目录".into());
    let file = save_in(&dir.0, root, &snap).unwrap();
    let packed = fs::read(&file).unwrap();
    let mut raw = Vec::new();
    write_snapshot(&mut raw, root, &snap).unwrap();
    assert_eq!(&packed[..6], PACKED);
    assert!(packed.len() < raw.len());
    let read = load_snapshot(&file).unwrap();
    assert_eq!(read.sizes, snap.sizes);
    assert_eq!(read.incomplete, snap.incomplete);
    assert_eq!(
        baseline_in(&dir.0, root, false, 3, 0)
            .unwrap()
            .unwrap()
            .time,
        2
    );
    fs::write(&file, &packed[..packed.len() - 3]).unwrap();
    assert!(load_snapshot(&file).is_err());
    assert_eq!(
        baseline_in(&dir.0, root, false, 3, 0)
            .unwrap()
            .unwrap()
            .time,
        1
    );
}

#[test]
fn recent_and_daily_retention_is_per_root_and_preserves_readable_days() {
    let dir = Sandbox::new();
    let root = Path::new(r"C:\scope");
    let other = save_in(&dir.0, Path::new(r"D:\scope"), &snapshot(0, 99)).unwrap();
    for day in 1..=65 {
        for second in 1..=2 {
            save_in(&dir.0, root, &snapshot(day * DAY + second, 1)).unwrap();
        }
    }
    let mut failed = snapshot(65 * DAY + 3, 0);
    failed.incomplete.push(String::new());
    save_in(&dir.0, root, &failed).unwrap();
    for second in 1..=15 {
        save_in(&dir.0, root, &snapshot(66 * DAY + second, 2)).unwrap();
    }
    let times: Vec<_> = entries(&dir.0, root)
        .unwrap()
        .into_iter()
        .map(|s| s.entry.time)
        .collect();
    let expected: Vec<_> = (6..=15)
        .rev()
        .map(|s| 66 * DAY + s)
        .chain((7..=65).rev().map(|d| d * DAY + 2))
        .collect();
    assert_eq!(times, expected);
    assert_eq!(load_snapshot(&other).unwrap().sizes[""], 99);
}

#[test]
fn same_second_scans_keep_real_time_and_numeric_save_order_after_pruning() {
    let dir = Sandbox::new();
    let root = Path::new(r"C:\scope");
    for bytes in 1..=15 {
        save_in(&dir.0, root, &snapshot(100, bytes)).unwrap();
    }
    let scans: Vec<_> = entries(&dir.0, root)
        .unwrap()
        .into_iter()
        .map(|s| load_snapshot(&s.entry.file).unwrap())
        .collect();
    assert!(scans.iter().all(|s| s.time == 100));
    assert!(scans.iter().map(|s| s.sizes[""]).eq((6..=15).rev()));
    assert!(baseline_in(&dir.0, root, false, 100, 0).unwrap().is_none());
    assert_eq!(
        baseline_in(&dir.0, root, false, 101, 0)
            .unwrap()
            .unwrap()
            .sizes[""],
        15
    );
}

#[test]
fn periods_are_half_open_in_seconds_with_no_fallback_to_older_scans() {
    let dir = Sandbox::new();
    let root = Path::new(r"C:\scope");
    let now = 1_700_000_000;
    let baseline = |days| {
        baseline_in(&dir.0, root, false, now, days)
            .unwrap()
            .map(|s| s.time)
    };
    for time in [now - 30 * DAY - 1, now, now + 1] {
        save_in(&dir.0, root, &snapshot(time, 1)).unwrap();
    }
    assert_eq!(baseline(30), None);
    assert_eq!(baseline(0), Some(now - 30 * DAY - 1));
    for time in [now - 30 * DAY, now - 7 * DAY - 1, now - 7 * DAY, now - 1] {
        save_in(&dir.0, root, &snapshot(time, 1)).unwrap();
    }
    assert_eq!(baseline(0), Some(now - 1));
    assert_eq!(baseline(7), Some(now - 7 * DAY));
    assert_eq!(baseline(30), Some(now - 30 * DAY));
}

#[test]
fn legacy_names_validate_payload_and_allow_incomplete_children() {
    let dir = Sandbox::new();
    let root = Path::new(r"C:\");
    let path = |time| dir.0.join(format!("{}-{time}.bin", root_key(root)));
    let put = |time, source: &Path, snap: HistorySnapshot| {
        write_snapshot(&mut File::create(path(time)).unwrap(), source, &snap).unwrap();
    };
    fs::write(
        path(1),
        b"SCHIS1\x01\0\0\0\0\0\0\0\x00\x03\0\0\0C:\\\x01\0\0\0\0\0\0\0\x2a\0\0\0\0\0\0\0",
    )
    .unwrap();
    let mut partial = snapshot(2, 5);
    partial.incomplete.push("protected".into());
    put(2, root, partial);
    put(
        3,
        root,
        HistorySnapshot {
            sizes: HashMap::new(),
            ..snapshot(3, 1)
        },
    );
    put(
        4,
        root,
        HistorySnapshot {
            incomplete: vec![String::new()],
            ..snapshot(4, 1)
        },
    );
    put(
        5,
        root,
        HistorySnapshot {
            elevated: true,
            ..snapshot(5, 1)
        },
    );
    put(6, Path::new(r"D:\"), snapshot(6, 1));
    put(7, root, snapshot(10, 1));
    fs::write(path(8), b"truncated").unwrap();
    let baseline = |days, elevated| {
        baseline_in(&dir.0, Path::new(r"c:\"), elevated, 9, days)
            .unwrap()
            .unwrap()
    };
    assert_eq!(baseline(7, false).sizes[""], 42);
    assert_eq!(baseline(0, false).incomplete, ["protected"]);
    assert_eq!(baseline(7, true).time, 5);
}

#[test]
fn wrong_privilege_or_time_reads_only_the_fixed_header() {
    let root = Path::new(r"C:\scope");
    let mut data = Vec::new();
    write_snapshot(&mut data, root, &snapshot(42, 1)).unwrap();
    for (time, elevated) in [(42, true), (41, false)] {
        let mut input = data.as_slice();
        assert!(
            read_candidate(&mut input, root, time, elevated)
                .unwrap()
                .is_none()
        );
        assert_eq!(input.len(), data.len() - 15);
    }
}
