//! Scan evidence shared by recommendations and the confirmed cache executor.
use space_core::model::{F_HIDDEN, Node, NodeKind, Tree, Values};
use std::{cmp::Reverse, collections::BinaryHeap};

const LIMIT: usize = 24;
const CARGO_EFFECT: &str = "下次编译会慢一些。等项目编译完再清理。";
const GRADLE_EFFECT: &str = "下次打包时 Gradle 会自动重建，第一次会慢一些。";

fn children<'a>(tree: &'a Tree, node: &'a Node) -> impl Iterator<Item = &'a Node> {
    node.children
        .iter()
        .map(move |&id| &tree.nodes[id as usize])
}

fn has(tree: &Tree, node: &Node, kind: NodeKind, name: &str) -> bool {
    children(tree, node).any(|n| n.kind == kind && n.lname() == name && n.flags & !F_HIDDEN == 0)
}

// The scan root's label can be a full path. Retain the actual path components
// when the scan starts inside a project, without probing outside the scan.
fn ancestors(tree: &Tree, id: u32) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(id), move |&i| {
        (i != tree.root).then(|| tree.nodes[i as usize].parent)
    })
    .take_while(move |&i| i != tree.root)
    .map(move |i| tree.nodes[i as usize].lname())
    .chain(
        tree.root_path
            .to_str()
            .unwrap_or_default()
            .rsplit(['/', '\\'])
            .filter(|s| !s.is_empty()),
    )
}

fn android_data(name: &str) -> bool {
    ["sdk", "avd", ".android", "system-images", "platform-tools"]
        .iter()
        .any(|s| name.eq_ignore_ascii_case(s))
        || name
            .get(.."android-sdk".len())
            .is_some_and(|s| s.eq_ignore_ascii_case("android-sdk"))
        || name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("avd"))
}

fn hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn profile(name: &str) -> bool {
    name.eq_ignore_ascii_case("debug") || name.eq_ignore_ascii_case("release")
}

fn cargo_profile(tree: &Tree, parent: &Node) -> bool {
    let dir = |name| has(tree, parent, NodeKind::Dir, name);
    let lock = |name| has(tree, parent, NodeKind::File, name);
    (dir("build") || dir(".fingerprint"))
        && (lock(".cargo-lock")
            || lock(".cargo-build-lock")
            || dir(".fingerprint") && dir("build") && dir("deps"))
}

fn incremental_unit(tree: &Tree, unit: &Node) -> bool {
    let mut graph = false;
    if !unit.is_dir() || !unit.lname().contains('-') || android_data(unit.lname()) {
        return false;
    }
    for session in children(tree, unit) {
        if !session.lname().starts_with("s-") || session.lname().ends_with("-working") {
            return false;
        }
        if session.kind == NodeKind::File && session.lname().ends_with(".lock") {
            continue;
        }
        if !session.is_dir() {
            return false;
        }
        for file in children(tree, session) {
            if file.kind != NodeKind::File {
                return false;
            }
            match file.lname() {
                "dep-graph.bin" => graph = true,
                "query-cache.bin" | "work-products.bin" | "metadata.rmeta" => {}
                name if name.ends_with(".o") || name.ends_with(".obj") => {}
                _ => return false,
            }
        }
    }
    graph
}

// Older Cargo puts libraries in deps alongside test executables and DLLs.
// Newer Cargo uses build/<crate>/<hash>/out next to fingerprint. Only a
// directory consisting entirely of hashed library intermediates qualifies.
fn libraries(tree: &Tree, node: &Node, expected: Option<&str>) -> bool {
    let mut library = false;
    for file in children(tree, node) {
        let Some((stem, ext)) = file.lname().rsplit_once('.') else {
            return false;
        };
        let Some((name, hash)) = stem.rsplit_once('-') else {
            return false;
        };
        if file.kind != NodeKind::File || !hex(hash, 16) || expected.is_some_and(|s| hash != s) {
            return false;
        }
        match ext {
            "rlib" | "rmeta" if name.starts_with("lib") => library = true,
            "d" => {}
            _ => return false,
        }
    }
    library
}

fn gradle_version(name: &str) -> bool {
    (2..=3).contains(&name.split('.').count())
        && name
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn locked_cache(tree: &Tree, node: &Node, lock: &str, payload: impl Fn(&str) -> bool) -> bool {
    has(tree, node, NodeKind::File, lock)
        && node.children.len() > 1
        && children(tree, node)
            .all(|n| n.kind == NodeKind::File && (n.lname() == lock || payload(n.lname())))
}

// files-2.1/<group>/<module>/<version>/<checksum>/<artifact>. Gradle omits
// leading zeroes in these checksum directory names.
fn modules(tree: &Tree, node: &Node, depth: u8) -> bool {
    !node.children.is_empty()
        && children(tree, node).all(|n| match depth {
            0 => {
                n.kind == NodeKind::File
                    && matches!(
                        n.lname().rsplit_once('.'),
                        Some((_, "jar" | "aar" | "pom" | "module"))
                    )
            }
            1 => {
                n.is_dir()
                    && (32..=40).contains(&n.lname().len())
                    && n.lname().bytes().all(|b| b.is_ascii_hexdigit())
                    && modules(tree, n, 0)
            }
            _ => n.is_dir() && !android_data(n.lname()) && modules(tree, n, depth - 1),
        })
}

// Transforms can also unpack native tools (e.g. aapt2.exe), sources and
// resources. Select one complete immutable entry, never the transforms root.
fn transform(tree: &Tree, id: u32) -> bool {
    let node = &tree.nodes[id as usize];
    if node.children.len() != 3
        || !has(tree, node, NodeKind::File, "metadata.bin")
        || !has(tree, node, NodeKind::File, "results.bin")
        || !has(tree, node, NodeKind::Dir, "transformed")
    {
        return false;
    }
    let mut artifact = false;
    for child in tree.subtree(id).skip(1) {
        let n = &tree.nodes[child as usize];
        if n.parent == id || (n.is_dir() && !android_data(n.lname())) {
            continue;
        }
        if n.kind != NodeKind::File {
            return false;
        }
        match n.lname() {
            s if s.ends_with(".jar") || s.ends_with(".dex") => artifact = true,
            s if s.starts_with(".gradle-") && s.ends_with(".marker") => {}
            _ => return false,
        }
    }
    artifact
}

pub fn identify(tree: &Tree, id: u32) -> Option<(&'static str, &'static str, &'static str)> {
    let node = tree.nodes.get(id as usize)?;
    if id == tree.root || !node.is_dir() || node.flags & !F_HIDDEN != 0 || node.children.is_empty()
    {
        return None;
    }
    let parent = tree.nodes.get(node.parent as usize)?;
    let path = || ancestors(tree, node.parent);
    let info = match node.lname() {
        "incremental" | "deps" if profile(path().next()?) && cargo_profile(tree, parent) => {
            let title = match node.lname() {
                "incremental" if children(tree, node).all(|unit| incremental_unit(tree, unit)) => {
                    "Cargo 增量编译缓存"
                }
                "deps" if libraries(tree, node, None) => "Cargo 依赖编译缓存",
                _ => return None,
            };
            ("Cargo", title, CARGO_EFFECT)
        }
        // An interrupted session in one crate must not hide completed units
        // belonging to other crates. Never select a working session or its lock.
        _ if parent.lname() == "incremental"
            && node.parent != tree.root
            && profile(path().nth(1)?)
            && cargo_profile(tree, tree.nodes.get(parent.parent as usize)?)
            && incremental_unit(tree, node) =>
        {
            ("Cargo", "Cargo 增量编译缓存", CARGO_EFFECT)
        }
        "out" => {
            let mut path = path();
            let hash = path.next()?;
            if !hex(hash, 16)
                || !path.nth(1)?.eq_ignore_ascii_case("build")
                || !profile(path.next()?)
                || !has(tree, parent, NodeKind::Dir, "fingerprint")
                || !libraries(tree, node, Some(hash))
            {
                return None;
            }
            ("Cargo", "Cargo 依赖编译缓存", CARGO_EFFECT)
        }
        "files-2.1"
            if path().next()?.eq_ignore_ascii_case("modules-2")
                && path().nth(1)?.eq_ignore_ascii_case("caches")
                && has(tree, parent, NodeKind::File, "modules-2.lock")
                && modules(tree, node, 4) =>
        {
            (
                "Gradle",
                "Gradle 下载的依赖包",
                "下次打包要重新下载这些包。如果要离线工作，或用的是私有仓库，建议保留。",
            )
        }
        "build-cache-1"
            if path().next()?.eq_ignore_ascii_case("caches")
                && locked_cache(tree, node, "build-cache-1.lock", |s| {
                    s == "gc.properties" || hex(s, 32)
                })
                && children(tree, node).any(|n| hex(n.lname(), 32)) =>
        {
            ("Gradle", "Gradle 本地构建缓存", GRADLE_EFFECT)
        }
        "generated-gradle-jars" | "javacompile" => {
            let mut path = path();
            let version = path.next()?;
            if !gradle_version(version) || !path.next()?.eq_ignore_ascii_case("caches") {
                return None;
            }
            let title = match node.lname() {
                "javacompile"
                    if locked_cache(tree, node, "javacompile.lock", |s| {
                        matches!(s, "jaranalysis.bin" | "classanalysis.bin")
                    }) =>
                {
                    "Gradle Java 编译分析缓存"
                }
                "generated-gradle-jars"
                    if locked_cache(tree, node, "generated-gradle-jars.lock", |s| {
                        s.strip_prefix("gradle-api-")
                            .and_then(|s| s.strip_suffix(".jar"))
                            == Some(version)
                    }) =>
                {
                    "Gradle API 生成缓存"
                }
                _ => return None,
            };
            ("Gradle", title, GRADLE_EFFECT)
        }
        name if hex(name, 32) => {
            let mut path = path();
            if !path.next()?.eq_ignore_ascii_case("transforms")
                || !gradle_version(path.next()?)
                || !path.next()?.eq_ignore_ascii_case("caches")
                || !transform(tree, id)
            {
                return None;
            }
            ("Gradle", "Gradle 依赖转换缓存", GRADLE_EFFECT)
        }
        _ => return None,
    };
    (!path().any(android_data)).then_some(info)
}

/// A standard Gradle home may also match a broad catalog backup rule. Only
/// approved payloads beneath its caches directory qualify for direct removal.
pub fn verified(tree: &Tree, id: u32) -> Option<(&'static str, &'static str, &'static str)> {
    let info = identify(tree, id)?;
    let path = tree.path_of(id);
    if ordinary_location(&path).is_none() {
        let rule = crate::rules::classify_path(&path)?;
        if info.0 != "Gradle"
            || rule.tier != crate::rules::RiskTier::Tier2Confirm
            || !crate::knowledge::identify(&path)?
                .software
                .eq_ignore_ascii_case("Gradle")
        {
            return None;
        }
    }
    crate::rules::reviewable_directory(tree, id).then_some(info)
}

/// Include the selected directory itself, but never expand to its siblings.
pub fn find(tree: &Tree, vals: &Values, root: u32) -> Vec<u32> {
    let mut best = BinaryHeap::new();
    if tree.nodes.get(root as usize).is_none() {
        return Vec::new();
    }
    let mut range = tree.subtree(root);
    while let Some(id) = range.next() {
        if !tree.nodes[id as usize].is_dir() {
            continue;
        }
        let bytes = vals.size[id as usize];
        if bytes == 0
            || best.len() == LIMIT && best.peek().is_some_and(|&(size, _)| Reverse(bytes) >= size)
        {
            range.start = tree.subtree(id).end;
        } else if verified(tree, id).is_some() {
            best.push((Reverse(bytes), id));
            if best.len() > LIMIT {
                best.pop();
            }
            range.start = tree.subtree(id).end;
        }
    }
    best.into_sorted_vec()
        .into_iter()
        .map(|(_, id)| id)
        .collect()
}

/// None for managed data; otherwise whether the file is in a download folder.
pub fn ordinary_location(path: &std::path::Path) -> Option<bool> {
    if crate::knowledge::identify(path).is_some() {
        return None;
    }
    let mut download = false;
    for part in path.parent().into_iter().flat_map(std::path::Path::iter) {
        let name = part.to_string_lossy().to_lowercase();
        match name.as_str() {
            "windows" | "windows.old" | "programdata" | "windowsapps" | "systemapps"
            | "recovery" | "msocache" | "config.msi" | "node_modules" | ".venv" | ".git"
            | "steamapps" | "backup" | "backups" | "备份" | "dropbox" | "icloud drive"
            | "google drive" | "appdata" | "packages" | "service worker" | "cachestorage"
            | "indexeddb" => return None,
            "downloads" | "download" | "下载" | "下载目录" | "迅雷下载" => {
                download = true
            }
            _ => {}
        }
    }
    Some(download)
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_core::{filter::Filter, model::SizeMode, scan::RawNode};

    fn file(name: &str, bytes: u64) -> RawNode {
        RawNode {
            name: name.into(),
            kind: NodeKind::File,
            alloc: bytes,
            apparent: bytes,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children: vec![],
        }
    }

    fn dir(name: &str, children: Vec<RawNode>) -> RawNode {
        RawNode {
            kind: NodeKind::Dir,
            children,
            ..file(name, 0)
        }
    }

    fn scan(path: &str, children: Vec<RawNode>) -> (Tree, Values) {
        let tree = Tree::from_scan(dir(path, children), path.into());
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        (tree, vals)
    }

    fn nested(path: &str, node: RawNode) -> RawNode {
        path.rsplit('/')
            .fold(node, |child, name| dir(name, vec![child]))
    }

    fn cargo_debug() -> Vec<RawNode> {
        let unit =
            |hash: &str, files| dir(hash, vec![dir("fingerprint", vec![]), dir("out", files)]);
        vec![
            file(".cargo-lock", 0),
            file("space-cleaner.exe", 500),
            dir(
                "build",
                vec![dir(
                    "demo",
                    vec![
                        unit(
                            "239d23295cd635f6",
                            vec![file("libdemo-239d23295cd635f6.rlib", 60)],
                        ),
                        unit(
                            "1234567890abcdef",
                            vec![
                                file("libdemo-1234567890abcdef.rmeta", 100),
                                file("app.exe", 800),
                            ],
                        ),
                        unit(
                            "0123456789abcdef",
                            vec![
                                file("libdemo-0123456789abcdef.rlib", 100),
                                file("gen.rs", 700),
                            ],
                        ),
                    ],
                )],
            ),
            dir(
                "incremental",
                vec![dir(
                    "demo-01umkci3xhwp2",
                    vec![
                        file("s-hpd3yc8vbb-0yvqwey.lock", 0),
                        dir(
                            "s-hpd3yc8vbb-0yvqwey-3xidgyhdr",
                            vec![file("dep-graph.bin", 80), file("abc.o", 10)],
                        ),
                    ],
                )],
            ),
        ]
    }

    #[test]
    fn cargo_uses_profile_siblings_even_for_a_focused_selection() {
        let (tree, vals) = scan(r"D:\myapp\space\target\Debug", cargo_debug());
        let ids = find(&tree, &vals, tree.root);
        assert_eq!(
            ids.iter()
                .map(|&id| tree.nodes[id as usize].lname())
                .collect::<Vec<_>>(),
            ["incremental", "out"]
        );
        for id in ids {
            assert_eq!(identify(&tree, id).unwrap().0, "Cargo");
            assert_eq!(find(&tree, &vals, id), [id]);
        }
        assert!(identify(&tree, tree.root).is_none());
        assert!(identify(&tree, u32::MAX).is_none());
    }

    #[test]
    fn interrupted_crate_does_not_hide_independent_completed_units() {
        let mut debug = cargo_debug();
        let cache = debug.last_mut().unwrap();
        cache.children.push(dir(
            "other-123456",
            vec![dir(
                "s-pending-working",
                vec![file("dep-graph.part.bin", 500)],
            )],
        ));
        let (tree, vals) = scan(r"D:\project\target\debug", debug);
        let ids = find(&tree, &vals, tree.root);
        assert_eq!(ids.len(), 2);
        assert_eq!(tree.nodes[ids[0] as usize].lname(), "demo-01umkci3xhwp2");
        assert!(
            ids.iter()
                .all(|&id| !tree.path_of(id).to_string_lossy().contains("other-"))
        );
    }

    #[test]
    fn cargo_requires_real_markers_and_rejects_mixed_payloads() {
        let (tree, vals) = scan(r"E:\work\target\debug", vec![cargo_debug().pop().unwrap()]);
        assert!(find(&tree, &vals, tree.root).is_empty());

        let mut incremental = cargo_debug().pop().unwrap();
        incremental.children[0].children[1]
            .children
            .push(file("settings.toml", 10));
        let mut deps = dir("deps", vec![file("libdemo-1234567890abcdef.rmeta", 30)]);
        deps.children.push(file("demo-1234567890abcdef.exe", 100));
        let (tree, vals) = scan(
            r"E:\work\target\debug",
            vec![
                file(".cargo-lock", 0),
                dir("build", vec![]),
                incremental,
                deps,
            ],
        );
        assert!(find(&tree, &vals, tree.root).is_empty());
    }

    fn entry(index: usize, payload: &str, bytes: u64) -> RawNode {
        dir(
            &format!("{index:032x}"),
            vec![
                file("metadata.bin", 0),
                file("results.bin", 0),
                nested("transformed/instrumented", file(payload, bytes)),
            ],
        )
    }

    #[test]
    fn custom_gradle_home_returns_only_verified_children() {
        let group = nested(
            "org.demo/lib/2.0/27ea854a134c2f8ce5de60b521e1836bf125ac03",
            file("lib-2.0.jar", 80),
        );
        let (tree, vals) = scan(
            r"D:\cash\.actua-tools\gradle\caches",
            vec![
                dir(
                    "modules-2",
                    vec![file("modules-2.lock", 0), dir("files-2.1", vec![group])],
                ),
                dir(
                    "8.11.1",
                    vec![
                        dir(
                            "generated-gradle-jars",
                            vec![
                                file("generated-gradle-jars.lock", 0),
                                file("gradle-api-8.11.1.jar", 60),
                            ],
                        ),
                        dir(
                            "transforms",
                            vec![entry(1, "api.jar", 90), entry(2, "aapt2.exe", 500)],
                        ),
                        dir(
                            "javaCompile",
                            vec![file("javaCompile.lock", 0), file("classAnalysis.bin", 5)],
                        ),
                        dir("cc-keystore", vec![file("gradle.keystore", 100)]),
                    ],
                ),
                dir(
                    "build-cache-1",
                    vec![
                        file("build-cache-1.lock", 0),
                        file("0123456789abcdef0123456789abcdef", 15),
                    ],
                ),
            ],
        );
        let ids = find(&tree, &vals, tree.root);
        assert_eq!(
            ids.iter()
                .map(|&id| vals.size[id as usize])
                .collect::<Vec<_>>(),
            [90, 80, 60, 15, 5]
        );
        for id in ids {
            assert_eq!(identify(&tree, id).unwrap().0, "Gradle");
            assert_eq!(find(&tree, &vals, id), [id]);
        }
    }

    #[test]
    fn ordinary_names_android_data_and_unverified_ancestors_are_excluded() {
        for path in [
            r"D:\android-sdk\target\debug",
            r"E:\AVD\phone\target\debug",
            r"E:\Pixel.AVD\target\debug",
        ] {
            let (tree, vals) = scan(path, cargo_debug());
            assert!(find(&tree, &vals, tree.root).is_empty());
        }
        let (tree, vals) = scan(
            r"D:\work",
            vec![
                nested("Android/Sdk", dir("debug", cargo_debug())),
                dir(
                    "gradle",
                    vec![dir(
                        "caches",
                        vec![
                            dir(
                                "modules-2",
                                vec![
                                    file("modules-2.lock", 0),
                                    dir("files-2.1", vec![file("mine.jar", 10)]),
                                ],
                            ),
                            nested("preview/transforms", entry(0, "demo.jar", 30)),
                        ],
                    )],
                ),
                dir(
                    "target",
                    vec![dir(
                        "debug",
                        vec![
                            dir("deps", vec![file("demo.txt", 50)]),
                            dir("incremental", vec![file("test.o", 20)]),
                        ],
                    )],
                ),
            ],
        );
        assert!(find(&tree, &vals, tree.root).is_empty());
    }

    #[test]
    fn focused_scan_keeps_largest_nonempty_entries_and_breaks_ties_by_node() {
        let (tree, vals) = scan(
            r"E:\tools\gradle\caches\9.8.2\transforms",
            (0..LIMIT + 4)
                .map(|i| entry(i, "lib.jar", (i / 2) as u64))
                .collect(),
        );
        let ids = find(&tree, &vals, tree.root);
        assert_eq!(ids.len(), LIMIT);
        assert_eq!(vals.size[ids[0] as usize], ((LIMIT + 3) / 2) as u64);
        assert_eq!(vals.size[*ids.last().unwrap() as usize], 2);
        assert!(ids[0] < ids[1]);
        assert!(find(&tree, &vals, 1).is_empty());
    }
}
