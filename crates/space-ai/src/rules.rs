use crate::knowledge;
use serde::{Deserialize, Serialize};
use space_core::model::{F_CLOUD_PLACEHOLDER, F_DENIED, F_REPARSE, Node, NodeKind, Tree, Values};
use space_core::scan::F_INCOMPLETE;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum RiskTier {
    /// Unbypassable safety redline: never suggest or allow automated deletion.
    Redline,
    /// Pure caches / crash dumps / temp files.
    Tier0Safe,
    /// Low-risk items with clear side effects (must notify user).
    Tier1Caution,
    /// Requires explicit user decision (toolchains, multi-installs, app data).
    Tier2Confirm,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuleMatch {
    pub tier: RiskTier,
    pub title: &'static str,
    pub side_effect: &'static str,
    pub recommended_action: &'static str,
}

// These conservative substring guards predate the inventory. Keep them separate
// from its exact, anchored matches: no data file can weaken a redline.
const PROTECTED_NAMES: &[(&str, &str)] = &[
    ("system volume information", "系统还原点与卷影副本"),
    ("$recycle.bin", "系统回收站元数据目录"),
    (
        "package cache",
        "安装包修复缓存（删除将导致软件无法修复/卸载）",
    ),
    ("installercache", "安装器缓存（删除将影响卸载与修复）"),
    ("tencent files", "QQ 接收文件与聊天数据"),
    ("xwechat_files", "微信接收文件与聊天数据"),
    ("wechat files", "微信接收文件与聊天数据"),
    (
        "jianyingpro user data",
        "剪映草稿与工程数据（绝不可手动删除）",
    ),
];

#[derive(Default, Clone, Copy)]
enum Parent {
    Windows,
    ProgramData,
    ProgramDataMicrosoft,
    #[default]
    Other,
}

impl Parent {
    fn descend(self, name: &str) -> Result<Self, &'static str> {
        let name = name.trim_end_matches(' ');
        if name == ".." {
            return Err("路径包含上级目录跳转（..），已强制拦截");
        }
        let name = name.trim_end_matches(['.', ' ']);
        if name.is_empty() {
            return Ok(self);
        }
        let reason = match name {
            "spacecleanerbackups" => "清理备份，请从备份管理操作",
            "program files" => "已安装应用程序主目录",
            "program files (x86)" => "已安装 32 位应用程序主目录",
            "driverstore" => "Windows 现役驱动仓库",
            "documents" => "用户文档目录",
            "desktop" => "用户桌面目录",
            "pictures" => "用户图片目录",
            "videos" => "用户视频目录",
            "saved games" => "用户游戏存档",
            ".ssh" => "SSH 密钥与配置",
            ".gnupg" => "GPG 密钥目录",
            ".aws" => "云服务凭据配置",
            ".kube" => "Kubernetes 集群凭据",
            "windows" if matches!(self, Self::ProgramDataMicrosoft) => "系统核心运行数据",
            "windows" => return Ok(Self::Windows),
            "programdata" => return Ok(Self::ProgramData),
            "microsoft" if matches!(self, Self::ProgramData) => {
                return Ok(Self::ProgramDataMicrosoft);
            }
            _ if name.starts_with("onedrive") => "OneDrive 同步目录",
            _ if matches!(self, Self::Windows) && name.starts_with("winsxs") => {
                "Windows 组件存储（含大量硬链接，仅能通过官方 DISM 维护）"
            }
            _ if matches!(self, Self::Windows) && name.starts_with("system32") => {
                "Windows 系统核心目录"
            }
            _ if matches!(self, Self::Windows) && name.starts_with("syswow64") => {
                "Windows 32位系统兼容层"
            }
            _ if matches!(self, Self::Windows) && name.starts_with("installer") => {
                "已安装软件修复与卸载依赖库"
            }
            _ => {
                for &(needle, reason) in PROTECTED_NAMES {
                    if name.contains(needle) {
                        return Err(reason);
                    }
                }
                return Ok(Self::Other);
            }
        };
        Err(reason)
    }

    fn at(lower: &str) -> Result<Self, &'static str> {
        let parts = if lower.as_bytes().get(1) == Some(&b':') {
            &lower[2..]
        } else {
            lower
        };
        parts
            .split(['/', '\\'])
            .try_fold(Self::Other, Self::descend)
    }
}

/// Unbypassable redline check. Also rejects parent traversal (`..`) segments.
pub fn check_hard_redline(path: &Path) -> Option<&'static str> {
    Parent::at(&path.to_string_lossy().to_lowercase()).err()
}

pub fn classify_path(path: &Path) -> Option<RuleMatch> {
    let lower = path.to_string_lossy().to_lowercase();
    if let Err(reason) = Parent::at(&lower) {
        return Some(RuleMatch {
            tier: RiskTier::Redline,
            title: "安全红线保护目录",
            side_effect: reason,
            recommended_action: "禁止自动清理",
        });
    }
    path.to_str()?;
    knowledge::cleanup_rule(&lower)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuickCandidate {
    // Scan-local only: never reuse a node ID from a persisted or remote report.
    #[serde(skip)]
    pub node: u32,
    pub path: String,
    pub bytes: u64,
    pub tier: RiskTier,
    pub title: String,
    pub side_effect: String,
    pub recommended_action: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct QuickScanReport {
    pub tier0: Vec<QuickCandidate>,
    pub tier1: Vec<QuickCandidate>,
    pub tier2: Vec<QuickCandidate>,
    pub protected_redline_count: usize,
}

impl QuickScanReport {
    pub fn total_reclaimable_bytes(&self) -> u64 {
        self.tier0
            .iter()
            .chain(self.tier1.iter())
            .chain(self.tier2.iter())
            .map(|c| c.bytes)
            .sum()
    }
}

fn ordinary(node: &Node) -> bool {
    matches!(node.kind, NodeKind::Dir | NodeKind::File)
        && node.flags & (F_REPARSE | F_DENIED | F_CLOUD_PLACEHOLDER) == 0
}

/// Walk visible regular files using the existing lowercase arena and redline
/// state. This is metadata inspection only, not permission to clean a path.
pub fn inspectable_files(tree: &Tree, root: u32) -> impl Iterator<Item = u32> + '_ {
    let mut frames = Vec::new();
    let mut id = root;
    if available_path(tree, root)
        && let Ok(state) = Parent::at(&tree.path_of(root).to_string_lossy().to_lowercase())
    {
        frames.push((tree.subtree(root).end, state));
    }
    std::iter::from_fn(move || {
        loop {
            let &(end, parent) = frames.last()?;
            if id >= end {
                frames.pop();
                continue;
            }
            let current = id;
            let node = &tree.nodes[current as usize];
            id = tree.subtree(current).end;
            if !ordinary(node) {
                continue;
            }
            let state = if current == root {
                parent
            } else {
                if !knowledge::valid_component(node.name()) {
                    continue;
                }
                let Ok(next) = parent.descend(node.lname()) else {
                    continue;
                };
                next
            };
            if node.is_dir() {
                if current != root {
                    frames.push((id, state));
                }
                id = current + 1;
            } else if node.flags & F_INCOMPLETE == 0 {
                return Some(current);
            }
        }
    })
}

// Validate the ancestry before assembling a path. A focused scan may start
// *below* a junction, an unavailable directory, or a cloud placeholder.
fn available_path(tree: &Tree, mut id: u32) -> bool {
    for _ in 0..tree.nodes.len() {
        let Some(node) = tree.nodes.get(id as usize) else {
            return false;
        };
        if !ordinary(node) {
            return false;
        }
        if id == tree.root {
            return true;
        }
        if !knowledge::valid_component(node.name()) {
            return false;
        }
        id = node.parent;
        if !tree.nodes.get(id as usize).is_some_and(Node::is_dir) {
            return false;
        }
    }
    false
}

// A cache containing a protected descendant cannot be offered as a single job.
// Check the scan in memory, even below min_bytes. The cleaner still verifies
// the live filesystem independently before execution.
fn subtree_blocked(tree: &Tree, root: u32) -> bool {
    let mut stack = vec![(root, Parent::Other)];
    while let Some((id, parent)) = stack.pop() {
        let node = &tree.nodes[id as usize];
        if !ordinary(node)
            || node.flags & F_INCOMPLETE != 0
            || !knowledge::valid_component(node.name())
        {
            return true;
        }
        let Ok(state) = parent.descend(node.lname()) else {
            return true;
        };
        stack.extend(node.children.iter().map(|&child| (child, state)));
    }
    false
}

/// Shared scan-time eligibility for manual and AI selections. Unknown regular
/// files are eligible for manual review only; this does not assign them a tier.
/// The caller still chooses the action using `classify_path` and checks live file identity.
pub fn eligible_node(tree: &Tree, id: u32) -> bool {
    checked_target(tree, id).is_some()
}

pub(crate) fn checked_target(tree: &Tree, id: u32) -> Option<(PathBuf, Option<RuleMatch>)> {
    if id == tree.root || !available_path(tree, id) {
        return None;
    }
    let node = &tree.nodes[id as usize];
    if node.flags & F_INCOMPLETE != 0 {
        return None;
    }
    let path = tree.path_of(id);
    let rule = classify_path(&path);
    if rule.as_ref().is_some_and(|m| m.tier == RiskTier::Redline) {
        return None;
    }
    if node.is_dir() {
        if rule.is_none() || subtree_blocked(tree, id) {
            return None;
        }
    } else {
        // All catalog anchors describe directories. A file can inherit its
        // parent's rule, but its own name must never introduce a new one.
        if knowledge::cursor(&path).is_some_and(|hit| hit.is_scope_root()) {
            return None;
        }
        if let Some(m) = &rule {
            let parent = classify_path(&tree.path_of(node.parent))?;
            if parent.tier != m.tier || parent.title != m.title {
                return None;
            }
        }
    }
    Some((path, rule))
}

pub fn quick_scan_tree(tree: &Tree, vals: &Values, min_bytes: u64) -> QuickScanReport {
    quick_scan_subtree(tree, vals, tree.root, min_bytes)
}

// A blocked child disqualifies a bulk action, not an independent old file in
// a verified cache. Never recurse into a blocked subtree, never substitute
// direct deletion for a tool-specific purge, and keep this shortlist bounded.
fn collect_isolated_files(
    tree: &Tree,
    vals: &Values,
    id: u32,
    min_bytes: u64,
    report: &mut QuickScanReport,
) {
    let path = tree.path_of(id);
    if !tree.nodes[id as usize].is_dir()
        || !available_path(tree, id)
        || !classify_path(&path).is_some_and(|r| r.tier == RiskTier::Tier0Safe)
    {
        return;
    }
    let extension = match tree.nodes[id as usize].lname() {
        "temp" => "tmp",
        "crashdumps" | "minidump" => "dmp",
        _ => return,
    };
    let cutoff = space_core::model::now_unix_secs() - 7 * 86400;
    let mut top = std::collections::BinaryHeap::new();
    for &child in &tree.nodes[id as usize].children {
        let n = &tree.nodes[child as usize];
        if n.kind != NodeKind::File
            || !ordinary(n)
            || n.added() <= 0
            || n.added() > cutoff
            || vals.size[child as usize] < min_bytes.max(1 << 20)
            || n.lname()
                .rsplit_once('.')
                .is_none_or(|(_, ext)| ext != extension)
        {
            continue;
        }
        let Some((_, Some(rule))) = checked_target(tree, child) else {
            continue;
        };
        if rule.tier != RiskTier::Tier0Safe {
            continue;
        }
        top.push((std::cmp::Reverse(vals.size[child as usize]), child));
        if top.len() > 20 {
            top.pop();
        }
    }
    for (std::cmp::Reverse(bytes), node) in top.into_sorted_vec() {
        let file = tree.path_of(node);
        let Some(rule) = classify_path(&file) else {
            continue;
        };
        report.tier0.push(QuickCandidate {
            node,
            path: file.display().to_string(),
            bytes,
            tier: rule.tier,
            title: rule.title.into(),
            side_effect: rule.side_effect.into(),
            recommended_action: rule.recommended_action.into(),
        });
    }
}

pub fn quick_scan_subtree(
    tree: &Tree,
    vals: &Values,
    start: u32,
    min_bytes: u64,
) -> QuickScanReport {
    let mut report = QuickScanReport::default();
    if !available_path(tree, start) || vals.size.len() != tree.nodes.len() {
        return report;
    }
    let path = tree.path_of(start);
    let Ok(parent) = Parent::at(&path.to_string_lossy().to_lowercase()) else {
        report.protected_redline_count = 1;
        return report;
    };
    let mut stack = vec![(start, parent, knowledge::cursor(&path))];
    while let Some((id, state, hit)) = stack.pop() {
        let node = &tree.nodes[id as usize];
        if !ordinary(node) {
            continue;
        }
        let bytes = vals.size[id as usize];
        if bytes == 0 || bytes < min_bytes {
            continue;
        }
        if id != start && hit.is_some_and(|h| h.actionable()) {
            if let Some((p, Some(m))) = checked_target(tree, id) {
                let cand = QuickCandidate {
                    node: id,
                    path: p.to_string_lossy().into_owned(),
                    bytes,
                    tier: m.tier,
                    title: m.title.to_string(),
                    side_effect: m.side_effect.to_string(),
                    recommended_action: m.recommended_action.to_string(),
                };
                match m.tier {
                    RiskTier::Tier0Safe => report.tier0.push(cand),
                    RiskTier::Tier1Caution => report.tier1.push(cand),
                    RiskTier::Tier2Confirm => report.tier2.push(cand),
                    RiskTier::Redline => {}
                }
            } else {
                report.protected_redline_count += 1;
                collect_isolated_files(tree, vals, id, min_bytes, &mut report);
            }
            // Stopping here deduplicates parent/child candidates across all tiers.
            continue;
        }
        if node.is_dir() {
            for &child in &node.children {
                let n = &tree.nodes[child as usize];
                if vals.size[child as usize] < min_bytes || n.is_pseudo() {
                    continue;
                }
                let Ok(next) = state.descend(n.lname()) else {
                    report.protected_redline_count += 1;
                    continue;
                };
                // Catalog paths name directories. A file can inherit a cache
                // scope (when focused inside one), but never start such a scope.
                if n.is_dir() || hit.is_some_and(|h| h.actionable()) {
                    stack.push((child, next, hit.map(|h| h.child(n.lname()))));
                }
            }
        }
    }
    report.tier0.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    report.tier1.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    report.tier2.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_names_do_not_authorize_cleanup() {
        for path in [
            r"D:\work\Temp\project",
            r"D:\work\CrashDumpsArchive",
            r"D:\Projects\MyGame\CrashDumps",
            r"D:\Projects\MyGame\ShaderCache",
            r"C:\Projects\AppData\Local\Temp",
            r"C:\Projects\Windows\Minidump",
            r"D:\Projects\pip\Cache",
            r"D:\Projects\npm-cache",
            r"C:\Users\Bob\AppData\Local\CrashDumps-old",
            r"C:\Users\Bob\AppData\Local\Temp.\file",
            r"C:\Users\Bob\AppData\Local\Temp\secret:stream",
            r"\\server\Users\Bob\AppData\Local\Temp",
            r"Users\Bob\AppData\Local\Temp",
            r"C:\npm-cache-old",
            r"C:\MyMinidump",
        ] {
            assert!(classify_path(Path::new(path)).is_none());
        }
        assert!(
            check_hard_redline(Path::new(r"D:\SpaceCleanerBackups\backup_1\CrashDumps")).is_some()
        );
    }

    #[test]
    fn redlines_are_never_classified_as_cleanable() {
        assert_eq!(
            classify_path(Path::new(r"C:\Windows\WinSxS\Temp"))
                .unwrap()
                .tier,
            RiskTier::Redline
        );
        assert_eq!(
            classify_path(Path::new(r"C:\Users\Alice\Documents\WeChat Files\cache"))
                .unwrap()
                .tier,
            RiskTier::Redline
        );
        assert_eq!(
            classify_path(Path::new(r"C:\Windows\LiveKernelReports\WATCHDOG.dmp"))
                .unwrap()
                .tier,
            RiskTier::Tier0Safe
        );
        assert_eq!(
            classify_path(Path::new(
                r"C:\Users\Alice\AppData\Local\Google\Chrome\User Data\OptGuideOnDeviceModel"
            ))
            .unwrap()
            .tier,
            RiskTier::Tier1Caution
        );
        assert!(check_hard_redline(Path::new(r"C:\Temp\..\Windows\System32")).is_some());
        for path in [
            r"C:\Users\Bob\AppData\Local\Temp\Documents\x",
            r"C:\Users\Bob\AppData\Local\CrashDumps\.ssh",
            r"C:\Users\Bob\AppData\Local\Temp\..\data",
            r"C:\Users\Bob\AppData\Local\Temp\Windows\\System32",
            r"C:\ProgramData\Microsoft\Windows",
            r"C:\Program Files (x86)\Steam\steamapps\shadercache",
            r"D:\SpaceCleanerBackups\Temp",
            r"C:\Users\Bob\AppData\Local\Temp\OneDrive - Family",
        ] {
            assert_eq!(
                classify_path(Path::new(path)).unwrap().tier,
                RiskTier::Redline,
                "{path}"
            );
        }
    }

    #[test]
    fn official_cache_actions_only_target_cache_roots() {
        for name in [r"pip\Cache", "npm-cache"] {
            let root = format!(r"C:\Users\A\AppData\Local\{name}");
            assert_eq!(
                classify_path(Path::new(&root)).unwrap().tier,
                RiskTier::Tier0Safe
            );
            let child = format!(r"{root}\packages\files");
            assert!(knowledge::identify(Path::new(&child)).is_some());
            assert!(classify_path(Path::new(&child)).is_none());
        }
    }

    fn fixture() -> Tree {
        use space_core::scan::RawNode;
        let mk_file = |name: &str, bytes: u64| RawNode {
            name: name.into(),
            kind: NodeKind::File,
            alloc: bytes,
            apparent: bytes,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children: Vec::new(),
        };
        let mk_dir = |name: &str, children: Vec<RawNode>| RawNode {
            name: name.into(),
            kind: NodeKind::Dir,
            alloc: 0,
            apparent: 0,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children,
        };

        let raw = mk_dir(
            "Users",
            vec![
                mk_dir(
                    "AppA",
                    vec![mk_dir(
                        "CrashDumps",
                        vec![mk_file("video.bin", 50 * 1024 * 1024)],
                    )],
                ),
                mk_dir(
                    "AppB",
                    vec![mk_dir(
                        "AppData",
                        vec![mk_dir(
                            "Local",
                            vec![
                                mk_dir("Temp", vec![mk_file("b.tmp", 60 * 1024 * 1024)]),
                                mk_dir(
                                    "CrashDumps",
                                    vec![mk_file("a.dmp", 4096), mk_file(".ssh", 1)],
                                ),
                                mk_file("npm-cache", 4096),
                                mk_file("notes.txt", 256),
                                mk_dir("pip", vec![mk_file("Cache", 2048)]),
                                mk_dir("Google", vec![mk_file("Chrome", 2048)]),
                            ],
                        )],
                    )],
                ),
            ],
        );
        Tree::from_scan(raw, PathBuf::from(r"D:\Users"))
    }

    #[test]
    fn eligible_node_requires_real_directories_and_preserves_manual_files() {
        let tree = fixture();
        let id = |tail: &str| {
            tree.find_node_by_path(Path::new(&format!(r"D:\Users\AppB\AppData\Local\{tail}")))
                .unwrap()
        };
        assert!(eligible_node(&tree, id("notes.txt")));
        assert!(eligible_node(&tree, id("Temp")));
        assert!(eligible_node(&tree, id(r"Temp\b.tmp")));
        assert!(!eligible_node(&tree, tree.root));
        assert!(!eligible_node(&tree, u32::MAX));
        for file in ["npm-cache", r"pip\Cache"] {
            let target = id(file);
            assert_eq!(
                classify_path(&tree.path_of(target)).unwrap().tier,
                RiskTier::Tier0Safe
            );
            assert!(!eligible_node(&tree, target), "{file}");
        }
        assert!(!eligible_node(&tree, id(r"Google\Chrome")));
        assert!(!eligible_node(&tree, id(r"CrashDumps\.ssh")));
        assert!(!eligible_node(&tree, id("CrashDumps")));
    }

    #[test]
    fn unavailable_ancestors_and_descendants_block_manual_ai_and_focused_scan() {
        use space_core::{filter::Filter, model::SizeMode};
        let mut tree = fixture();
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let cache = tree
            .find_node_by_path(Path::new(r"D:\Users\AppB\AppData\Local\Temp"))
            .unwrap();
        let file = tree.nodes[cache as usize].children[0];
        let local = tree.nodes[cache as usize].parent;
        let ancestor = tree.nodes[local as usize].parent;
        tree.nodes[file as usize].flags = F_INCOMPLETE;
        assert!(!eligible_node(&tree, cache));
        assert!(!eligible_node(&tree, file));
        assert!(quick_scan_tree(&tree, &vals, 1).tier0.is_empty());
        tree.nodes[file as usize].flags = 0;
        for blocked in [ancestor, cache, file] {
            for flag in [F_REPARSE, F_DENIED, F_CLOUD_PLACEHOLDER] {
                tree.nodes[blocked as usize].flags = flag;
                assert!(!eligible_node(&tree, cache));
                assert!(!eligible_node(&tree, file));
                assert!(quick_scan_subtree(&tree, &vals, local, 1).tier0.is_empty());
                assert!(
                    knowledge::summarize(&tree, &vals, local)
                        .iter()
                        .all(|u| u.low_risk_bytes == 0)
                );
                tree.nodes[blocked as usize].flags = 0;
            }
        }
        for kind in [
            NodeKind::Link,
            NodeKind::Other,
            NodeKind::Free,
            NodeKind::Unknown,
        ] {
            tree.nodes[file as usize].kind = kind;
            assert!(!eligible_node(&tree, file));
            assert!(!eligible_node(&tree, cache));
        }
    }

    #[test]
    fn incomplete_cache_keeps_only_separately_eligible_old_files() {
        let mut tree = fixture();
        let local = tree
            .find_node_by_path(Path::new(r"D:\Users\AppB\AppData\Local"))
            .unwrap();
        let cache = tree
            .find_node_by_path(Path::new(r"D:\Users\AppB\AppData\Local\Temp"))
            .unwrap();
        let file = tree.nodes[cache as usize].children[0];
        tree.nodes[cache as usize].flags = F_INCOMPLETE;
        let vals = tree.compute_values(
            space_core::model::SizeMode::OnDisk,
            &space_core::filter::Filter::default(),
            false,
            false,
        );
        tree.nodes[file as usize].mtime = space_core::model::now_unix_secs();
        assert!(
            quick_scan_subtree(&tree, &vals, local, 1 << 20)
                .tier0
                .is_empty()
        );
        tree.nodes[file as usize].mtime -= 8 * 86400;
        let result = quick_scan_subtree(&tree, &vals, local, 1 << 20);
        assert_eq!(result.tier0.len(), 1);
        assert_eq!(result.tier0[0].node, file);
        assert!(!eligible_node(&tree, cache));
        tree.nodes[file as usize].flags = F_REPARSE;
        assert!(
            quick_scan_subtree(&tree, &vals, local, 1 << 20)
                .tier0
                .is_empty()
        );
    }
    #[test]
    fn quick_scan_subtree_scopes_to_focus_dir() {
        use space_core::{filter::Filter, model::SizeMode};
        let tree = fixture();
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let app_a = tree
            .find_node_by_path(Path::new(r"D:\Users\AppA"))
            .expect("AppA node");
        let app_b = tree
            .find_node_by_path(Path::new(r"D:\Users\AppB"))
            .expect("AppB node");

        let sub_a = quick_scan_subtree(&tree, &vals, app_a, 1024);
        assert!(sub_a.tier0.is_empty());

        let sub_b = quick_scan_subtree(&tree, &vals, app_b, 1024);
        assert_eq!(sub_b.tier0.len(), 1);
        assert_eq!(sub_b.protected_redline_count, 1);
        assert!(sub_b.tier0[0].path.to_lowercase().contains("appb"));
        assert_eq!(
            quick_scan_tree(&tree, &vals, 1024).total_reclaimable_bytes(),
            60 << 20
        );
        assert_eq!(
            knowledge::summarize(&tree, &vals, tree.root)[0].low_risk_bytes,
            60 << 20
        );
    }
}
