//! Reproducible, isolated in-memory workload. Does not enumerate a drive.
//! cargo run --release -p space-core --example profile
use space_core::{
    filter::Filter,
    history,
    layout::{LayoutParams, RectF, compute_treemap},
    model::{Node, NodeKind, SizeMode, Tree, now_unix_secs},
    scan::RawNode,
};
use std::{hint::black_box, path::Path, time::Instant};

fn make(name: String, bytes: u64, children: Vec<RawNode>) -> RawNode {
    RawNode {
        name: name.into(),
        kind: if children.is_empty() {
            NodeKind::File
        } else {
            NodeKind::Dir
        },
        alloc: bytes,
        apparent: bytes,
        mtime: 100,
        ctime: 100,
        atime: 100,
        flags: 0,
        children,
    }
}
fn fixture() -> RawNode {
    let file = |i: u64| {
        make(
            format!("asset-{i:08}.bin"),
            4096 * (1 + (i * 32771) % 1024),
            vec![],
        )
    };
    let mut dirs = vec![make("Wide".into(), 0, (0..100_000).map(file).collect())];
    for i in 0..100 {
        let sub = (0..200)
            .map(|j| {
                make(
                    format!("package-{j:04}"),
                    0,
                    (0..20).map(|k| file(i * 4000 + j * 20 + k)).collect(),
                )
            })
            .collect();
        dirs.push(make(
            format!("Application-{i:03}"),
            0,
            vec![make(
                if i % 2 == 0 { "Cache" } else { "Modules" }.into(),
                0,
                sub,
            )],
        ));
    }
    make("sample".into(), 0, dirs)
}
fn measure<R>(name: &str, mut f: impl FnMut() -> R) {
    let mut times = [0.0; 7];
    for time in &mut times {
        let start = Instant::now();
        black_box(f());
        *time = start.elapsed().as_secs_f64() * 1000.;
    }
    times.sort_by(f64::total_cmp);
    println!("{name}: {:.2} ms (median)", times[3]);
}
#[cfg(windows)]
fn memory() {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let len = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: writable counters of the specified size for the current process.
    unsafe {
        let mut mem: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut mem, len) != 0 {
            println!(
                "working set: {:.1} MiB, peak {:.1} MiB",
                mem.WorkingSetSize as f64 / 1048576.,
                mem.PeakWorkingSetSize as f64 / 1048576.
            );
        }
    }
}
#[cfg(not(windows))]
fn memory() {}
fn main() {
    // Isolate snapshot files and retention from the real user's history.
    const CHILD: &str = "SPACE_CLEANER_PROFILE_SANDBOX";
    let Some(sandbox) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env(CHILD, dir.path())
            .env("LOCALAPPDATA", dir.path())
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    };
    assert!(history::history_dir().starts_with(&sandbox));
    let root = Path::new(&sandbox).join("sample");
    let raw = fixture();
    let start = Instant::now();
    let tree = Tree::from_scan(raw, root.clone());
    println!(
        "{} nodes x {} B, build {:.2} ms",
        tree.nodes.len(),
        size_of::<Node>(),
        start.elapsed().as_secs_f64() * 1000.
    );
    let values = |filter: &Filter| tree.compute_values(SizeMode::OnDisk, filter, false, false);
    let vals = values(&Filter::default());
    assert_eq!(vals.files[0], 500_000);
    memory();
    measure("totals", || values(&Filter::default()));
    let filter = Filter::parse("/cache/", now_unix_secs());
    measure("path filter", || {
        let v = values(&filter);
        assert_eq!(v.files[0], 200_000);
        v
    });
    memory();
    measure("largest 50", || {
        tree.top_largest_files(0, SizeMode::OnDisk, 50)
    });
    let params = LayoutParams {
        max_depth: 4,
        expanded: &Default::default(),
        collapsed: &Default::default(),
        min_box: 12.,
        header_h: 22.,
        pad: 3.,
        gap: 2.,
    };
    let wide = tree.nodes[0].children[0];
    measure("100k treemap", || {
        compute_treemap(&tree, &vals, wide, RectF::new(0., 0., 1100., 720.), &params)
    });
    let snapshot = || {
        history::capture_snapshot(
            &tree,
            &vals,
            now_unix_secs(),
            space_core::elevation::is_elevated(),
        )
    };
    measure("snapshot", snapshot);
    let snap = snapshot();
    measure("diff", || history::compute_changes(&tree, &vals, &snap));
    let start = Instant::now();
    let path = history::save_snapshot(&root, &snap).unwrap();
    println!(
        "snapshot: {} bytes, save {:.2} ms",
        path.metadata().unwrap().len(),
        start.elapsed().as_secs_f64() * 1000.
    );
    assert_eq!(history::load_snapshot(&path).unwrap().sizes, snap.sizes);
    memory();
}
