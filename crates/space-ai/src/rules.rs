use crate::knowledge;
use serde::{Deserialize, Serialize};
use space_core::model::{F_CLOUD_PLACEHOLDER, F_DENIED, F_REPARSE, Node, NodeKind, Tree, Values};
use space_core::scan::F_INCOMPLETE;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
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
    DriveRoot,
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
            "pagefile.sys" if matches!(self, Self::DriveRoot) => {
                "Windows 虚拟内存分页文件（请通过系统高级属性调整，禁止删除）"
            }
            "hiberfil.sys" if matches!(self, Self::DriveRoot) => {
                "Windows 休眠系统文件（请通过 powercfg 管理，禁止删除）"
            }
            "swapfile.sys" if matches!(self, Self::DriveRoot) => {
                "Windows UWP 内存交换文件（系统锁定，禁止删除）"
            }
            "dumpstack.log.tmp" if matches!(self, Self::DriveRoot) => {
                "Windows 内核崩溃堆栈系统日志（禁止删除）"
            }
            "spacecleanerbackups" => "清理备份，请从备份管理操作",
            "spacecleanermoved" => {
                "跨盘软链接迁移存储目录，请通过「清理记录 → 跨盘软链接迁移」还原"
            }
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
        let (start, parts) = if lower.as_bytes().get(1) == Some(&b':') {
            (Self::DriveRoot, &lower[2..])
        } else {
            (Self::Other, lower)
        };
        parts.split(['/', '\\']).try_fold(start, Self::descend)
    }
}

/// Unbypassable redline check. Also rejects parent traversal (`..`) segments.
pub fn check_hard_redline(path: &Path) -> Option<&'static str> {
    Parent::at(&path.to_string_lossy().to_lowercase()).err()
}

/// Validates that a directory is safe for cross-drive move + NTFS junction relocation.
pub fn check_junction_eligible(path: &Path) -> Result<(), &'static str> {
    if let Some(reason) = check_hard_redline(path) {
        return Err(reason);
    }
    let s = path.to_string_lossy().replace('/', "\\");
    let bytes = s.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return Err("仅支持固定盘符路径的跨盘软链接迁移");
    }
    let parts: Vec<&str> = s[2..]
        .split('\\')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 2 {
        return Err("禁止对盘符根目录或顶层系统目录建立软链接");
    }
    if parts
        .first()
        .is_some_and(|p| p.eq_ignore_ascii_case("windows"))
    {
        return Err("禁止对 Windows 系统目录及其子目录建立跨盘软链接");
    }
    if let Some(last) = parts.last().map(|p| p.to_ascii_lowercase())
        && matches!(
            last.as_str(),
            "users"
                | "public"
                | "default"
                | "appdata"
                | "local"
                | "roaming"
                | "locallow"
                | "programdata"
                | "windows"
        )
    {
        return Err("不能直接迁移用户配置或系统父级目录，请选择具体子目录");
    }
    Ok(())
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

/// Disjoint skipped scopes (one directory or file per decision), not a count
/// of all descendants. Bytes are visible scan values, never an estimate.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct ScopeStats {
    pub count: usize,
    pub bytes: u64,
}

impl ScopeStats {
    fn merge(&mut self, other: Self) {
        self.count += other.count;
        self.bytes = self.bytes.saturating_add(other.bytes);
    }
    fn add(&mut self, bytes: u64) {
        self.count += 1;
        self.bytes = self.bytes.saturating_add(bytes);
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct QuickScanStats {
    pub redline: ScopeStats,
    /// Includes incomplete reads; if known children are examined separately,
    /// the missing part counts as one scope with zero known bytes.
    pub unavailable: ScopeStats,
    pub below_threshold: ScopeStats,
    pub no_rule: ScopeStats,
    pub root_only: ScopeStats,
    pub age_or_type: ScopeStats,
    pub truncated: ScopeStats,
}

impl QuickScanStats {
    pub fn merge(&mut self, other: Self) {
        self.redline.merge(other.redline);
        self.unavailable.merge(other.unavailable);
        self.below_threshold.merge(other.below_threshold);
        self.no_rule.merge(other.no_rule);
        self.root_only.merge(other.root_only);
        self.age_or_type.merge(other.age_or_type);
        self.truncated.merge(other.truncated);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct QuickScanReport {
    pub tier0: Vec<QuickCandidate>,
    pub tier1: Vec<QuickCandidate>,
    pub tier2: Vec<QuickCandidate>,
    pub protected_redline_count: usize,
    #[serde(default)]
    pub stats: QuickScanStats,
}

impl QuickScanReport {
    fn push(&mut self, node: u32, bytes: u64, path: PathBuf, rule: RuleMatch) {
        let tier = match rule.tier {
            RiskTier::Tier0Safe => &mut self.tier0,
            RiskTier::Tier1Caution => &mut self.tier1,
            RiskTier::Tier2Confirm => &mut self.tier2,
            RiskTier::Redline => return,
        };
        tier.push(QuickCandidate {
            node,
            path: path.to_string_lossy().into_owned(),
            bytes,
            tier: rule.tier,
            title: rule.title.into(),
            side_effect: rule.side_effect.into(),
            recommended_action: rule.recommended_action.into(),
        });
    }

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

#[derive(Clone, Copy)]
enum Block {
    Redline,
    Unavailable,
}

impl Block {
    fn record(self, stats: &mut QuickScanStats, bytes: u64) {
        match self {
            Self::Redline => stats.redline.add(bytes),
            Self::Unavailable => stats.unavailable.add(bytes),
        }
    }
}

fn child_state(parent: Parent, node: &Node) -> Result<Parent, Block> {
    if !ordinary(node) || !knowledge::valid_component(node.name()) {
        return Err(Block::Unavailable);
    }
    parent.descend(node.lname()).map_err(|_| Block::Redline)
}

// A cache containing a protected descendant cannot be offered as a single job.
// Check even below min_bytes. The root path is already validated (its scan
// label need not be a single component). Keep only one frame per depth.
fn check_subtree(tree: &Tree, root: u32, state: Parent) -> Result<(), Block> {
    if tree.nodes[root as usize].flags & F_INCOMPLETE != 0 {
        return Err(Block::Unavailable);
    }
    let mut stack = vec![(tree.nodes[root as usize].children.iter(), state)];
    while let Some((children, parent)) = stack.last_mut() {
        let Some(&id) = children.next() else {
            stack.pop();
            continue;
        };
        let node = &tree.nodes[id as usize];
        let next = child_state(*parent, node)?;
        if node.flags & F_INCOMPLETE != 0 {
            return Err(Block::Unavailable);
        }
        if !node.children.is_empty() {
            stack.push((node.children.iter(), next));
        }
    }
    Ok(())
}

/// Shared scan-time eligibility for manual and AI selections. Unknown regular
/// files are eligible for manual review only; this does not assign them a tier.
/// The caller still chooses the action using `classify_path` and checks live file identity.
pub fn eligible_node(tree: &Tree, id: u32) -> bool {
    checked_target(tree, id).is_some()
}

/// Structural gate only. Callers must also prove a specific cache layout;
/// passing this check alone never grants a directory cleanup permission.
pub fn reviewable_directory(tree: &Tree, id: u32) -> bool {
    if id == tree.root || !available_path(tree, id) || !tree.nodes[id as usize].is_dir() {
        return false;
    }
    let path = tree.path_of(id);
    let Some(name) = path.to_str() else {
        return false;
    };
    let Ok(parent) = Parent::at(&name.to_lowercase()) else {
        return false;
    };
    check_subtree(tree, id, parent).is_ok()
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
        if rule.is_none() {
            return None;
        }
        let state = Parent::at(&path.to_str()?.to_lowercase()).ok()?;
        check_subtree(tree, id, state).ok()?;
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

// Apply the threshold to all eligible siblings before limiting the list.
// The second heap bounds the combined output across multiple partial caches.
const MAX_SUBITEMS: usize = 80;
type Shortlist = BinaryHeap<(Reverse<u64>, u32)>;

fn retain_largest(top: &mut Shortlist, bytes: u64, id: u32, dropped: &mut ScopeStats) {
    if top.len() == MAX_SUBITEMS
        && top
            .peek()
            .is_some_and(|&worst| (Reverse(bytes), id) >= worst)
    {
        dropped.add(bytes);
        return;
    }
    top.push((Reverse(bytes), id));
    if top.len() > MAX_SUBITEMS {
        let (Reverse(bytes), _) = top.pop().unwrap();
        dropped.add(bytes);
    }
}

#[derive(Clone, Copy)]
enum Subitems {
    /// Only regenerable Tier0 caches may split nested, partially read groups.
    PureCache,
    /// Temp/dump shortlists permit direct old files only.
    OldFiles(&'static str),
    /// Focused cache: aggregate direct children but never split blocked ones.
    Aggregate,
    /// Keep the original per-item threshold for non-cache rules.
    Individual,
}

struct QuickScan<'a> {
    tree: &'a Tree,
    vals: &'a Values,
    min_bytes: u64,
    report: QuickScanReport,
    subitems: Shortlist,
}

impl QuickScan<'_> {
    fn scan_scope(&mut self, id: u32, state: Parent, hit: knowledge::Cursor<'_>, focused: bool) {
        let tree = self.tree;
        let bytes = self.vals.size[id as usize];
        if !focused && let Some((path, Some(rule))) = checked_target(tree, id) {
            self.report.push(id, bytes, path, rule);
            return;
        }
        let stats = &mut self.report.stats;
        let path = tree.path_of(id);
        let Some(rule) = classify_path(&path) else {
            stats.no_rule.add(bytes);
            return;
        };
        if hit.root_only() {
            stats.root_only.add(bytes);
            return;
        }
        let regenerable = knowledge::identify(&path).is_some_and(|e| e.regenerable);
        let blocked = check_subtree(tree, id, state).err();
        if blocked.is_some() {
            self.report.protected_redline_count += 1;
        } else if !focused {
            // A failed target check unrelated to subtree safety is final.
            stats.unavailable.add(bytes);
            return;
        }
        let policy = match rule.tier {
            RiskTier::Tier0Safe if regenerable => Subitems::PureCache,
            RiskTier::Tier0Safe => {
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                let extension = match (hit.is_scope_root(), name.to_ascii_lowercase().as_str()) {
                    (true, "temp") => Some("tmp"),
                    (true, "crashdumps" | "minidump") => Some("dmp"),
                    _ => None,
                };
                match (blocked, extension) {
                    (_, Some(ext)) => Subitems::OldFiles(ext),
                    (None, None) => Subitems::Individual,
                    (Some(reason), None) => {
                        reason.record(stats, bytes);
                        return;
                    }
                }
            }
            RiskTier::Tier1Caution if focused && regenerable => Subitems::Aggregate,
            RiskTier::Tier1Caution | RiskTier::Tier2Confirm if focused => Subitems::Individual,
            _ => {
                blocked.unwrap_or(Block::Redline).record(stats, bytes);
                return;
            }
        };
        self.collect_subitems(id, state, hit, policy);
    }

    fn collect_subitems(
        &mut self,
        id: u32,
        state: Parent,
        hit: knowledge::Cursor<'_>,
        policy: Subitems,
    ) {
        let tree = self.tree;
        let stats = &mut self.report.stats;
        let cutoff = space_core::model::now_unix_secs() - 7 * 86400;
        let root = &tree.nodes[id as usize];
        if root.flags & F_INCOMPLETE != 0 {
            stats.unavailable.add(0);
        }
        let mut total = 0u64;
        let mut top = Shortlist::new();
        let mut dropped = ScopeStats::default();
        let mut stack = vec![(root.children.iter(), state, hit)];
        while let Some((children, parent, cursor)) = stack.last_mut() {
            let Some(&child) = children.next() else {
                stack.pop();
                continue;
            };
            let n = &tree.nodes[child as usize];
            let size = self.vals.size[child as usize];
            let next = match child_state(*parent, n) {
                Ok(next) => next,
                Err(reason) => {
                    reason.record(stats, size);
                    continue;
                }
            };
            let inherited = cursor.child(n.lname());
            if !inherited.actionable() || inherited.is_scope_root() {
                stats.no_rule.add(size);
                continue;
            }
            if n.is_dir()
                && let Err(reason) = check_subtree(tree, child, next)
            {
                // Only split regenerable Tier0 caches. Never cross an invalid,
                // denied, linked, cloud-backed or protected path component.
                if matches!(policy, Subitems::PureCache) {
                    if n.flags & F_INCOMPLETE != 0 {
                        stats.unavailable.add(0);
                    }
                    stack.push((n.children.iter(), next, inherited));
                } else {
                    reason.record(stats, size);
                }
                continue;
            }
            if n.flags & F_INCOMPLETE != 0 {
                stats.unavailable.add(size);
                continue;
            }
            if size == 0 {
                continue;
            }
            if let Subitems::OldFiles(ext) = policy
                && (n.kind != NodeKind::File
                    || n.added() <= 0
                    || n.added() > cutoff
                    || n.lname().rsplit_once('.').is_none_or(|(_, e)| e != ext))
            {
                stats.age_or_type.add(size);
                continue;
            }
            if matches!(policy, Subitems::Individual) && size < self.min_bytes {
                stats.below_threshold.add(size);
                continue;
            }
            total = total.saturating_add(size);
            retain_largest(&mut top, size, child, &mut dropped);
        }
        if total == 0 {
            return;
        }
        if total < self.min_bytes {
            stats.below_threshold.add(total);
            return;
        }
        stats.truncated.merge(dropped);
        for (Reverse(size), child) in top {
            retain_largest(&mut self.subitems, size, child, &mut stats.truncated);
        }
    }
}

pub fn quick_scan_subtree(
    tree: &Tree,
    vals: &Values,
    start: u32,
    min_bytes: u64,
) -> QuickScanReport {
    let mut scan = QuickScan {
        tree,
        vals,
        min_bytes,
        report: QuickScanReport::default(),
        subitems: Shortlist::new(),
    };
    if vals.size.len() != tree.nodes.len() || !available_path(tree, start) {
        scan.report
            .stats
            .unavailable
            .add(vals.size.get(start as usize).copied().unwrap_or(0));
        return scan.report;
    }
    let path = tree.path_of(start);
    let Ok(parent) = Parent::at(&path.to_string_lossy().to_lowercase()) else {
        scan.report.protected_redline_count = 1;
        scan.report.stats.redline.add(vals.size[start as usize]);
        return scan.report;
    };
    let mut stack = vec![(start, parent, knowledge::cursor(&path))];
    while let Some((id, state, hit)) = stack.pop() {
        let node = &tree.nodes[id as usize];
        let bytes = vals.size[id as usize];
        if !node.is_dir() {
            scan.report.stats.no_rule.add(bytes);
            continue;
        }
        if bytes < min_bytes || bytes == 0 {
            if bytes > 0 {
                scan.report.stats.below_threshold.add(bytes);
            } else if node.flags & F_INCOMPLETE != 0 {
                scan.report.stats.unavailable.add(0);
            }
            continue;
        }
        if let Some(scope) = hit.filter(|h| h.actionable()) {
            scan.scan_scope(id, state, scope, id == start);
            continue;
        }
        if node.flags & F_INCOMPLETE != 0 {
            scan.report.stats.unavailable.add(0);
        }
        for &child in &node.children {
            let n = &tree.nodes[child as usize];
            if n.is_pseudo() {
                continue;
            }
            let size = vals.size[child as usize];
            // Outside an actionable scope a file can never introduce a rule.
            // Keep the small-file fast path on whole-drive scans.
            if size < min_bytes && ordinary(n) && n.flags & F_INCOMPLETE == 0 {
                if size > 0 {
                    if n.is_dir() {
                        scan.report.stats.below_threshold.add(size);
                    } else {
                        scan.report.stats.no_rule.add(size);
                    }
                }
                continue;
            }
            match child_state(state, n) {
                Err(reason) => {
                    if matches!(reason, Block::Redline) {
                        scan.report.protected_redline_count += 1;
                    }
                    reason.record(&mut scan.report.stats, size);
                }
                Ok(next) if n.is_dir() => {
                    stack.push((child, next, hit.map(|h| h.child(n.lname()))));
                }
                Ok(_) if n.flags & F_INCOMPLETE != 0 => scan.report.stats.unavailable.add(size),
                Ok(_) if size > 0 => scan.report.stats.no_rule.add(size),
                Ok(_) => {}
            }
        }
    }
    let mut report = scan.report;
    // Only materialize paths for the bounded shortlist. Recheck each job with
    // exactly the same gate as manual/AI selections before returning it.
    for (Reverse(bytes), id) in scan.subitems.into_sorted_vec() {
        if let Some((path, Some(rule))) = checked_target(tree, id) {
            report.push(id, bytes, path, rule);
        } else {
            report.stats.unavailable.add(bytes);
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
    use space_core::{filter::Filter, model::SizeMode, scan::RawNode};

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

    fn mk_file(name: &str, bytes: u64) -> RawNode {
        RawNode {
            name: name.into(),
            kind: NodeKind::File,
            alloc: bytes,
            apparent: bytes,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children: Vec::new(),
        }
    }

    fn mk_dir(name: &str, children: Vec<RawNode>) -> RawNode {
        RawNode {
            kind: NodeKind::Dir,
            children,
            ..mk_file(name, 0)
        }
    }

    fn values(tree: &Tree) -> Values {
        tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false)
    }

    fn fixture() -> Tree {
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
    fn focused_cache_threshold_precedes_the_size_ranked_limit() {
        for (name, ext) in [("D3DSCache", "bin"), ("Temp", "tmp"), ("CrashDumps", "dmp")] {
            let files = (0..256)
                .map(|i| RawNode {
                    mtime: space_core::model::now_unix_secs() - 8 * 86400,
                    ..mk_file(&format!("{i}.{ext}"), 4096 + i)
                })
                .collect();
            let tree = Tree::from_scan(
                mk_dir("Local", vec![mk_dir(name, files)]),
                r"D:\Users\A\AppData\Local".into(),
            );
            let vals = values(&tree);
            let cache = tree.nodes[0].children[0];
            let whole = quick_scan_tree(&tree, &vals, 1 << 20);
            assert_eq!(whole.tier0.len(), 1);
            assert_eq!(whole.tier0[0].node, cache);
            let report = quick_scan_subtree(&tree, &vals, cache, 1 << 20);
            assert_eq!(report.tier0.len(), MAX_SUBITEMS, "{name}");
            for (i, item) in report.tier0.iter().enumerate() {
                assert_eq!(item.bytes, 4096 + 255 - i as u64);
                assert_eq!(tree.nodes[item.node as usize].parent, cache);
            }
            assert!(report.total_reclaimable_bytes() < 1 << 20);
            assert_eq!(report.stats.truncated.count, 256 - MAX_SUBITEMS);
            assert_eq!(
                report.total_reclaimable_bytes() + report.stats.truncated.bytes,
                vals.size[cache as usize]
            );
        }
    }

    #[test]
    fn partial_caches_share_a_limit_but_not_a_threshold() {
        let cache = |name: &str, bytes| RawNode {
            flags: F_INCOMPLETE,
            ..mk_dir(
                name,
                (0..MAX_SUBITEMS)
                    .map(|i| mk_file(&format!("{i}"), bytes))
                    .collect(),
            )
        };
        let tree = Tree::from_scan(
            mk_dir(
                "Local",
                vec![
                    cache("D3DSCache", 16 << 10),
                    mk_dir("electron", vec![cache("Cache", 32 << 10)]),
                ],
            ),
            r"D:\Users\A\AppData\Local".into(),
        );
        let vals = values(&tree);
        let report = quick_scan_tree(&tree, &vals, 1 << 20);
        assert_eq!(report.tier0.len(), MAX_SUBITEMS);
        assert!(report.tier0.iter().all(|c| c.bytes == 32 << 10));
        assert_eq!(report.stats.truncated.count, MAX_SUBITEMS);
        assert_eq!(report.stats.truncated.bytes, (MAX_SUBITEMS as u64) << 14);
        assert!(quick_scan_tree(&tree, &vals, 3 << 20).tier0.is_empty());
    }

    #[test]
    fn partial_pure_cache_splits_only_unsafe_groups_and_excludes_blocked_bytes() {
        let mut partial = mk_dir("partial", vec![mk_file("ok", 256 << 10)]);
        partial.flags = F_INCOMPLETE;
        let mut children = vec![
            mk_dir("clean", vec![mk_file("contents", 512 << 10)]),
            mk_dir(
                "mixed",
                vec![mk_file(".ssh", 1), mk_file("good", 256 << 10)],
            ),
            partial,
            mk_file("invalid:stream", 1 << 20),
        ];
        for (name, flag) in [
            ("denied", F_DENIED),
            ("junction", F_REPARSE),
            ("cloud", F_CLOUD_PLACEHOLDER),
        ] {
            let mut dir = mk_dir(name, vec![mk_file("not-visible", 1 << 20)]);
            dir.flags = flag;
            children.push(dir);
        }
        let tree = Tree::from_scan(
            mk_dir("Cache", vec![mk_dir("Cache_Data", children)]),
            r"D:\Users\A\AppData\Local\Google\Chrome\User Data\Default\Cache".into(),
        );
        let vals = values(&tree);
        for root in [tree.root, tree.nodes[0].children[0]] {
            let report = quick_scan_subtree(&tree, &vals, root, 1 << 20);
            let names: Vec<_> = report
                .tier0
                .iter()
                .map(|c| {
                    assert!(c.node != root && eligible_node(&tree, c.node));
                    tree.nodes[c.node as usize].name()
                })
                .collect();
            assert_eq!(names, ["clean", "good", "ok"]);
            assert_eq!(report.total_reclaimable_bytes(), 1 << 20);
            assert_eq!(report.stats.redline.bytes, 1);
            assert_eq!(report.stats.unavailable.count, 5);
            assert_eq!(report.stats.unavailable.bytes, 4 << 20);
            let below = quick_scan_subtree(&tree, &vals, root, (1 << 20) + 1);
            assert!(below.tier0.is_empty());
            assert_eq!(below.stats.below_threshold.bytes, 1 << 20);
        }
    }

    #[test]
    fn blocked_temp_and_dump_scopes_only_count_old_direct_files() {
        for (base, name, ext) in [
            (r"D:\Users\A\AppData\Local", "Temp", "TMP"),
            (r"D:\Users\A\AppData\Local", "CrashDumps", "DMP"),
            (r"C:\Windows", "Minidump", "DMP"),
        ] {
            let now = space_core::model::now_unix_secs();
            let old = |stem: &str| RawNode {
                mtime: now - 8 * 86400,
                ..mk_file(&format!("{stem}.{ext}"), 512 << 10)
            };
            let mut scope = mk_dir(
                name,
                vec![
                    old("first"),
                    old("second"),
                    RawNode {
                        ctime: now,
                        ..old("new")
                    },
                    mk_file(&format!("unknown.{ext}"), 512 << 10),
                    RawNode {
                        mtime: 1,
                        ..mk_file("wrong.txt", 512 << 10)
                    },
                    mk_dir("nested", vec![old("nested")]),
                    mk_file(".ssh", 1),
                ],
            );
            if name == "Temp" {
                scope.flags = F_INCOMPLETE;
            }
            let tree = Tree::from_scan(mk_dir("base", vec![scope]), base.into());
            let vals = values(&tree);
            for root in [tree.root, tree.nodes[0].children[0]] {
                let result = quick_scan_subtree(&tree, &vals, root, 1 << 20);
                assert_eq!(result.tier0.len(), 2, "{name}");
                assert_eq!(result.total_reclaimable_bytes(), 1 << 20);
                assert!(result.tier0[0].path.ends_with(&format!("first.{ext}")));
                assert!(result.tier0[1].path.ends_with(&format!("second.{ext}")));
                assert_eq!(result.stats.age_or_type.count, 4);
                assert_eq!(result.stats.redline.count, 1);
                assert!(
                    quick_scan_subtree(&tree, &vals, root, (1 << 20) + 1)
                        .tier0
                        .is_empty()
                );
            }
        }
    }

    #[test]
    fn focused_or_partial_official_caches_never_offer_individual_files() {
        for (base, name) in [
            (r"D:\Users\A\AppData\Local\pip", "Cache"),
            (r"D:\Users\A\AppData\Local", "npm-cache"),
        ] {
            let mut tree = Tree::from_scan(
                mk_dir("base", vec![mk_dir(name, vec![mk_file("data", 2 << 20)])]),
                base.into(),
            );
            let vals = values(&tree);
            let id = tree.nodes[0].children[0];
            assert_eq!(quick_scan_tree(&tree, &vals, 1).tier0[0].node, id);
            let focused = quick_scan_subtree(&tree, &vals, id, 1);
            assert!(focused.tier0.is_empty());
            assert_eq!(focused.stats.root_only.bytes, 2 << 20);
            tree.nodes[id as usize].flags = F_INCOMPLETE;
            let partial = quick_scan_tree(&tree, &vals, 1);
            assert!(partial.tier0.is_empty());
            assert_eq!(partial.stats.root_only.count, 1);
        }
    }

    #[test]
    fn quick_scan_subtree_scopes_to_focus_dir() {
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
        assert!(check_hard_redline(Path::new(r"C:\pagefile.sys")).is_some());
        assert!(check_hard_redline(Path::new(r"C:\hiberfil.sys")).is_some());
        assert!(check_hard_redline(Path::new(r"D:\swapfile.sys")).is_some());
        assert!(check_hard_redline(Path::new(r"D:\Temp\pagefile.sys")).is_none());
    }

    #[test]
    fn junction_eligibility_blocks_system_roots_and_allows_app_subfolders() {
        assert!(check_junction_eligible(Path::new(r"C:\")).is_err());
        assert!(check_junction_eligible(Path::new(r"C:\Users")).is_err());
        assert!(check_junction_eligible(Path::new(r"C:\Users\alice\AppData")).is_err());
        assert!(check_junction_eligible(Path::new(r"C:\Users\alice\AppData\Local")).is_err());
        assert!(check_junction_eligible(Path::new(r"C:\Windows\Temp")).is_err());
        assert!(check_junction_eligible(Path::new(r"D:\SpaceCleanerMoved\link_1")).is_err());
        assert!(check_junction_eligible(Path::new(r"C:\Users\alice\.cargo")).is_ok());
        assert!(check_junction_eligible(Path::new(r"C:\Users\alice\.ollama\models")).is_ok());
        assert!(
            check_junction_eligible(Path::new(r"C:\Users\alice\AppData\Local\Google\Chrome"))
                .is_ok()
        );
    }
}
