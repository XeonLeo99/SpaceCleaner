use super::*;

#[test]
fn partial_scans_compare_only_matching_verified_software_scopes() {
    let mut before = sample(1);
    before.software = BTreeMap::from([
        ("Steam".into(), 512),
        ("Chrome".into(), 1024),
        ("Other".into(), 100),
    ]);
    before.coverage = BTreeMap::from([("Steam".into(), 101), ("Chrome".into(), 202)]);
    let mut after = before.clone();
    after.time = 2;
    after.partial = true;
    after.coverage.insert("Chrome".into(), 303);
    after.software = BTreeMap::from([("Steam".into(), 768), ("Chrome".into(), 10)]);
    assert!(comparable(&before, &after));
    assert_eq!(software_changes(&before, &after), [("Steam".into(), 256)]);
    after.coverage.clear();
    assert!(!comparable(&before, &after));
    assert!(software_changes(&before, &after).is_empty());
}

fn sample(time: i64) -> Sample {
    Sample {
        time,
        ..Sample::default()
    }
}

#[test]
fn dense_rescans_keep_daily_coverage_and_consecutive_tail() {
    let mut samples = Vec::new();
    for day in 0..=120 {
        insert(&mut samples, sample(day * DAY + 1));
        insert(&mut samples, sample(day * DAY));
        let mut partial = sample(day * DAY + 2);
        partial.partial = true;
        insert(&mut samples, partial);
    }
    for second in (3..=100).rev() {
        insert(&mut samples, sample(120 * DAY + second));
    }
    insert(&mut samples, sample(DAY));
    assert!(samples.len() <= RECENT + DAYS as usize + 1);
    assert!(samples.windows(2).all(|w| w[0].time < w[1].time));
    assert_eq!(samples[0].time, 31 * DAY + 1);
    for day in 31..120 {
        assert_eq!(samples[day - 31].time, day as i64 * DAY + 1);
    }
    for (i, s) in samples.iter().rev().take(RECENT).enumerate() {
        assert_eq!(s.time, 120 * DAY + 100 - i as i64);
    }
}

#[test]
fn same_second_prefers_complete_then_keeps_first() {
    let mut samples = vec![Sample {
        partial: true,
        ..sample(5)
    }];
    assert!(insert(&mut samples, sample(5)));
    assert!(!insert(
        &mut samples,
        Sample {
            used: 42,
            ..sample(5)
        }
    ));
    assert_eq!(samples.len(), 1);
    assert!(!samples[0].partial);
    assert_eq!(samples[0].used, 0);
}

#[test]
fn signed_changes_require_reliable_forward_samples() {
    let mut old = sample(10);
    old.software = BTreeMap::from([("A".into(), 5), ("B".into(), u64::MAX), ("C".into(), 2)]);
    let mut new = sample(11);
    new.software = BTreeMap::from([("A".into(), 7), ("C".into(), 2), ("D".into(), u64::MAX)]);
    assert_eq!(
        software_changes(&old, &new),
        vec![
            ("B".into(), i64::MIN),
            ("D".into(), i64::MAX),
            ("A".into(), 2)
        ]
    );
    assert!(software_changes(&new, &old).is_empty());
    new.partial = true;
    assert!(software_changes(&old, &new).is_empty());
    new.partial = false;
    old.partial = true;
    assert!(software_changes(&old, &new).is_empty());
}

#[test]
fn reject_paths_and_oversized_inventories_instead_of_truncating() {
    let mut s = sample(1);
    s.software.insert(r"C:\private\file.txt".into(), 100);
    assert!(s.validate().is_err());
    s.software = (0..=MAX_SOFTWARE).map(|i| (i.to_string(), 1)).collect();
    assert!(s.validate().is_err());
}

#[cfg(windows)]
#[test]
fn isolated_private_store() {
    // Changing LOCALAPPDATA in the test runner would race other tests. Run
    // only this test in a fresh process with both storage locations isolated.
    const CHILD: &str = "SPACE_TIMELINE_TEST_DIR";
    let Some(temp) = std::env::var_os(CHILD) else {
        let temp = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "timeline::tests::isolated_private_store",
                "--nocapture",
            ])
            .current_dir(temp.path())
            .env(CHILD, temp.path())
            .env("LOCALAPPDATA", temp.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(temp.path().join("SpaceCleaner").join(DATA).exists());
        return;
    };
    assert_eq!(app_data_dir(), Path::new(&temp).join("SpaceCleaner"));
    let root = Path::new(r"D:\Example");
    let file = app_data_dir().join(DATA);
    assert!(load(root, false).unwrap().is_empty());
    assert!(!app_data_dir().exists());

    std::thread::scope(|scope| {
        for i in 1..=12 {
            scope.spawn(move || {
                record(root, false, sample(i)).unwrap();
                assert!(load(root, false).unwrap().iter().any(|s| s.time == i));
            });
        }
    });
    let saved = fs::read(&file).unwrap();
    assert!(saved.starts_with(b"dpapi:"));
    let all = record(Path::new("d:/EXAMPLE/"), false, sample(7)).unwrap();
    assert!(all.iter().map(|s| s.time).eq(1..=12));
    assert_eq!(fs::read(&file).unwrap(), saved);
    assert!(load(root, true).unwrap().is_empty());
    assert!(load(&root.join("sub"), false).unwrap().is_empty());
    record(root, true, sample(13)).unwrap();
    assert_eq!(load(root, true).unwrap().len(), 1);
    assert_eq!(load(root, false).unwrap().len(), 12);

    for i in 0..MAX_SERIES - 1 {
        record(&root.join(i.to_string()), false, sample(14)).unwrap();
    }
    assert!(load(root, false).unwrap().is_empty());
    assert_eq!(load(root, true).unwrap()[0].time, 13);

    write_private(DATA, &serde_json::json!({"V2": []})).unwrap();
    for invalid in [fs::read(&file).unwrap(), b"bad ciphertext".to_vec()] {
        fs::write(&file, &invalid).unwrap();
        assert!(load(root, true).is_err());
        assert!(record(root, true, sample(15)).is_err());
        assert_eq!(fs::read(&file).unwrap(), invalid);
    }
}
