use super::*;
use space_ai::cleaner::file_identity;
use std::path::Path;
mod execution;
mod queue;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CleanupPage {
    Suggestions,
    Plan,
    Pending,
    History,
    Recycle,
}

pub(crate) enum Confirmation {
    Jobs(Vec<CleanupJobItem>),
    Backup {
        manifest: BackupManifest,
        restore: bool,
    },
    Junction {
        manifest: JunctionManifest,
    },
    Command(OfficialCmd),
    Recycle {
        entries: Vec<space_ai::cleaner::RecycleEntry>,
        permanent: bool,
    },
}

pub(super) fn local_action(path: &Path, tier: RiskTier, is_dir: bool) -> CleanupActionKind {
    if tier != RiskTier::Tier0Safe {
        return CleanupActionKind::BackupAndClean;
    }
    if !is_dir {
        return CleanupActionKind::RecycleBin;
    }
    let lower = path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let software = space_ai::knowledge::identify(path).map(|e| e.software.as_str());
    if software == Some("Python pip") && lower.ends_with(r"\pip\cache") {
        CleanupActionKind::Official(OfficialCmd::PipCachePurge)
    } else if software == Some("npm") && lower.ends_with(r"\npm-cache") {
        CleanupActionKind::Official(OfficialCmd::NpmCacheClean)
    } else {
        CleanupActionKind::RecycleContents
    }
}

impl SelectableCleanupItem {
    pub(crate) fn rebuildable(&self) -> bool {
        self.action == CleanupActionKind::PurgeBuildCache
            && !Path::new(&self.path)
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("files-2.1"))
    }
    pub(super) fn focused_review(&self) -> bool {
        self.contents_only() || self.action == CleanupActionKind::PurgeBuildCache
    }
    // Only regenerable catalog caches can use the contents-only route.
    pub(super) fn contents_only(&self) -> bool {
        self.tier == RiskTier::Tier0Safe
            && matches!(
                self.action,
                CleanupActionKind::RecycleContents | CleanupActionKind::Official(_)
            )
            && space_ai::knowledge::identify(Path::new(&self.path)).is_some_and(|e| e.regenerable)
    }
}

pub(super) fn candidate(
    tree: &Tree,
    vals: &Values,
    id: u32,
    manual: bool,
) -> Option<SelectableCleanupItem> {
    let node = tree.nodes.get(id as usize)?;
    let path = tree.path_of(id);
    if vals.size[id as usize] == 0 {
        return None;
    }
    let mut software = space_ai::knowledge::identify(&path)
        .map(|e| e.software.clone())
        .unwrap_or_default();
    let (tier, mut title, effect, action, source) = if node.is_dir()
        && let Some((owner, title, effect)) = dev_cache::verified(tree, id)
    {
        software = owner.to_owned();
        (
            RiskTier::Tier2Confirm,
            title.to_owned(),
            effect,
            CleanupActionKind::PurgeBuildCache,
            "开发缓存",
        )
    } else if !space_ai::rules::eligible_node(tree, id) {
        return None;
    } else if let Some(rule) = classify_path(&path) {
        (
            rule.tier,
            rule.title.to_owned(),
            rule.side_effect,
            local_action(&path, rule.tier, node.is_dir()),
            "本地规则",
        )
    } else if manual && !node.is_dir() {
        (
            RiskTier::Tier2Confirm,
            node.name().to_string(),
            "你选中了这个文件。移入回收站后，可以从那里还原。",
            CleanupActionKind::RecycleBin,
            "手动选择",
        )
    } else {
        return None;
    };
    if action == CleanupActionKind::PurgeBuildCache && software == "Cargo" {
        let component = if node.lname() == "out" {
            path.ancestors()
                .nth(2)
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
        } else if tree.nodes[node.parent as usize].lname() == "incremental" {
            node.name().rsplit_once('-').map(|(name, _)| name)
        } else {
            None
        };
        if let Some(name) = component {
            title = format!("{name} · {title}");
        }
    }
    Some(SelectableCleanupItem {
        node: id,
        identity: None,
        created: node.ctime,
        modified: node.mtime,
        software,
        path: path.to_str()?.to_string(),
        bytes: vals.size[id as usize],
        title,
        tier,
        side_effect: effect.to_string(),
        action,
        source,
        selected: false,
    })
}

pub(super) fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

pub(super) fn same_selection(old: &SelectableCleanupItem, new: &SelectableCleanupItem) -> bool {
    old.identity.is_some()
        && old.action == new.action
        && old.tier == new.tier
        && old.bytes == new.bytes
        && old.modified == new.modified
        && old.created == new.created
        && old.path == new.path
        && file_identity(Path::new(&new.path)).ok() == old.identity
}

pub(super) fn quick_match(
    tree: &Tree,
    vals: &Values,
    scope: u32,
    id: u32,
    s: &space_ai::client::AiSuggestion,
) -> Option<SelectableCleanupItem> {
    let path = tree.path_of(id);
    if s.tier != RiskTier::Tier0Safe
        || !path.starts_with(tree.path_of(scope))
        || (scope == id && tree.nodes[id as usize].is_dir())
    {
        return None;
    }
    let local = candidate(tree, vals, id, false)?;
    let compatible = matches!(
        (local.action, s.action.as_str()),
        (
            CleanupActionKind::RecycleBin | CleanupActionKind::RecycleContents,
            "recycle"
        ) | (
            CleanupActionKind::Official(OfficialCmd::PipCachePurge),
            "pip_purge"
        ) | (
            CleanupActionKind::Official(OfficialCmd::NpmCacheClean),
            "npm_clean"
        )
    );
    (local.tier == RiskTier::Tier0Safe && compatible).then_some(local)
}

#[derive(PartialEq, Debug)]
pub(super) enum Endorsement {
    Local,
    Agreed,
    Conflict,
}

pub(super) fn endorsement(
    tree: &Tree,
    vals: &Values,
    scope: u32,
    local: &SelectableCleanupItem,
    suggestions: &[space_ai::client::AiSuggestion],
) -> Endorsement {
    // Snapshot relative paths may use `/`, even on Windows. Compare exactly
    // the same components as prompt aliasing, not the raw serialized spelling.
    let mut hits = suggestions
        .iter()
        .filter(|s| Path::new(&s.path) == Path::new(&local.path));
    match hits.next() {
        None => Endorsement::Local,
        Some(s)
            if hits.next().is_none() && quick_match(tree, vals, scope, local.node, s).is_some() =>
        {
            Endorsement::Agreed
        }
        Some(_) => Endorsement::Conflict,
    }
}

pub(super) fn validate_jobs(
    tree: &Tree,
    jobs: &[CleanupJobItem],
    groups: &[DuplicateGroup],
) -> Result<(), String> {
    if jobs.is_empty() {
        return Err("请先选择要处理的项目".into());
    }
    for (idx, job) in jobs.iter().enumerate() {
        let id = tree
            .find_node_by_path(&job.path)
            .ok_or("项目已不在扫描范围内")?;
        if tree.root == id
            || tree.nodes[id as usize].is_pseudo()
            || tree.path_of(id) != job.path
            || check_hard_redline(&job.path).is_some()
        {
            return Err("受保护或无效的清理路径".into());
        }
        if jobs[..idx].iter().any(|j| {
            overlap(&j.path, &job.path)
                || matches!(job.action, CleanupActionKind::Official(_)) && job.action == j.action
        }) {
            return Err("清理目标重叠或命令重复，请移除重复选择".into());
        }
    }
    for group in groups {
        let targeted = |p: &Path| jobs.iter().any(|j| p.starts_with(&j.path));
        if !group.nodes.iter().any(|&id| targeted(&tree.path_of(id))) {
            continue;
        }
        if !group.nodes.iter().any(|&id| {
            let p = tree.path_of(id);
            !targeted(&p)
                && p.metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.len() == group.size)
        }) {
            return Err("每组重复文件至少需要保留一份仍然存在的副本".into());
        }
    }
    Ok(())
}

pub(super) fn prune_values_for_node(
    tree: &Tree,
    vals: &mut Values,
    node_id: u32,
    contents_only: bool,
) {
    let idx = node_id as usize;
    if idx >= vals.size.len() {
        return;
    }
    let delta_size = vals.size[idx];
    let delta_files = vals.files[idx];
    if delta_size == 0 && delta_files == 0 {
        return;
    }
    let files = Arc::make_mut(&mut vals.files);
    for sub in tree.subtree(node_id) {
        if contents_only && sub == node_id {
            vals.size[idx] = 0;
            files[idx] = 0;
            continue;
        }
        let s = sub as usize;
        if s < vals.size.len() {
            vals.size[s] = 0;
            files[s] = 0;
        }
    }
    let mut cur = tree.nodes[idx].parent;
    while cur != space_core::model::NONE {
        let c = cur as usize;
        if c < vals.size.len() {
            vals.size[c] = vals.size[c].saturating_sub(delta_size);
            files[c] = files[c].saturating_sub(delta_files);
        }
        cur = tree.nodes[c].parent;
    }
}

pub(super) fn verify_retained_copies(
    jobs: &[CleanupJobItem],
    groups: &HashSet<Vec<PathBuf>>,
) -> Result<(), String> {
    let affected = |path: &Path| jobs.iter().any(|job| path.starts_with(&job.path));
    for group in groups {
        for original in group.iter().filter(|p| affected(p)) {
            if !group.iter().any(|p| {
                !affected(p) && space_ai::cleaner::same_file_contents(original, p).unwrap_or(false)
            }) {
                return Err(format!(
                    "未确认仍保留相同内容的副本：{}，请重新查重",
                    original.display()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_ai::client::AiSuggestion;
    use space_core::{model::NodeKind, scan::RawNode};
    #[test]
    fn retained_copy_must_still_be_identical_after_switching_scans() {
        let dir = std::env::temp_dir().join(format!("sc-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a");
        let b = dir.join("b");
        std::fs::write(&a, b"original").unwrap();
        std::fs::write(&b, b"original").unwrap();
        let groups = HashSet::from([vec![a.clone(), b.clone()]]);
        let jobs = [CleanupJobItem {
            path: a.clone(),
            title: String::new(),
            estimated_bytes: 8,
            action: CleanupActionKind::RecycleBin,
            scanned: None,
        }];
        assert!(verify_retained_copies(&jobs, &groups).is_ok());
        std::fs::write(&b, b"new-data").unwrap();
        assert!(verify_retained_copies(&jobs, &groups).is_err());
        std::fs::remove_file(&a).unwrap();
        std::fs::remove_file(&b).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
    fn node(name: &str, children: Vec<RawNode>) -> RawNode {
        let file = children.is_empty();
        RawNode {
            name: name.into(),
            kind: if file { NodeKind::File } else { NodeKind::Dir },
            alloc: if file { 42 } else { 0 },
            apparent: 42,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children,
        }
    }
    fn fixture() -> Tree {
        Tree::from_scan(
            node(
                "base",
                vec![
                    node(
                        "Local",
                        vec![
                            node("CrashDumps", vec![node("test.dmp", vec![])]),
                            node("personal.txt", vec![]),
                            node("GPUCache", vec![node("data", vec![])]),
                        ],
                    ),
                    node(
                        "Local2",
                        vec![node("CrashDumps", vec![node("dump.dmp", vec![])])],
                    ),
                ],
            ),
            PathBuf::from(r"C:\Users\Alice\AppData"),
        )
    }
    #[test]
    fn similar_names_inside_temp_never_launch_maintenance_commands() {
        let nested = Path::new(r"C:\Users\Alice\AppData\Local\Temp\npm-cache");
        let cache = Path::new(r"C:\Users\Alice\AppData\Local\npm-cache");
        assert_eq!(
            local_action(nested, RiskTier::Tier0Safe, true),
            CleanupActionKind::RecycleContents
        );
        assert_eq!(
            local_action(cache, RiskTier::Tier0Safe, true),
            CleanupActionKind::Official(OfficialCmd::NpmCacheClean)
        );
        assert_eq!(
            local_action(
                Path::new("C:/Users/Alice/AppData/Local/pip/Cache"),
                RiskTier::Tier0Safe,
                true
            ),
            CleanupActionKind::Official(OfficialCmd::PipCachePurge)
        );
    }
    #[test]
    fn ai_cannot_elevate_risk_change_action_or_escape_scope() {
        let tree = fixture();
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let id = |s: &str| tree.find_node_by_path(&tree.root_path.join(s)).unwrap();
        let scope = id("Local");
        let dumps = id(r"Local\CrashDumps");
        let mut s = AiSuggestion {
            title: String::new(),
            reason: String::new(),
            side_effect: String::new(),
            path: tree.path_of(dumps).display().to_string(),
            action: "recycle".into(),
            tier: RiskTier::Tier0Safe,
        };
        let eligible =
            |scope, id, s: &AiSuggestion| quick_match(&tree, &vals, scope, id, s).map(|i| i.action);
        assert_eq!(
            eligible(scope, dumps, &s),
            Some(CleanupActionKind::RecycleContents)
        );
        assert_eq!(eligible(dumps, dumps, &s), None);
        assert_eq!(eligible(id("Local2"), dumps, &s), None);
        for target in [
            r"Local2\CrashDumps",
            r"Local\personal.txt",
            r"Local\GPUCache",
        ] {
            assert_eq!(eligible(scope, id(target), &s), None);
        }
        for action in ["manual", "backup_clean", "pip_purge", "unknown"] {
            s.action = action.into();
            assert_eq!(eligible(scope, dumps, &s), None);
        }
        s.action = "recycle".into();
        s.tier = RiskTier::Tier1Caution;
        assert_eq!(eligible(scope, dumps, &s), None);
        let local = candidate(&tree, &vals, dumps, false).unwrap();
        s.path = s.path.replace('\\', "/");
        assert_eq!(
            endorsement(&tree, &vals, scope, &local, &[]),
            Endorsement::Local
        );
        assert_eq!(
            endorsement(&tree, &vals, scope, &local, &[s.clone()]),
            Endorsement::Conflict
        );
        s.tier = RiskTier::Tier0Safe;
        assert_eq!(
            endorsement(&tree, &vals, scope, &local, &[s.clone()]),
            Endorsement::Agreed
        );
        assert_eq!(
            endorsement(&tree, &vals, scope, &local, &[s.clone(), s]),
            Endorsement::Conflict
        );
    }
    #[test]
    fn overlapping_paths_and_last_copy_are_rejected() {
        let tree = fixture();
        let job = |name: &str| CleanupJobItem {
            title: name.into(),
            path: tree.root_path.join(name),
            action: CleanupActionKind::RecycleBin,
            estimated_bytes: 42,
            scanned: None,
        };
        let a = job(r"Local\CrashDumps\test.dmp");
        let b = job(r"Local2\CrashDumps\dump.dmp");
        assert!(validate_jobs(&tree, &[job("Local"), a.clone()], &[]).is_err());
        let group = DuplicateGroup {
            nodes: vec![
                tree.find_node_by_path(&a.path).unwrap(),
                tree.find_node_by_path(&b.path).unwrap(),
            ],
            size: 42,
        };
        assert!(validate_jobs(&tree, &[a, b], &[group]).is_err());
    }

    #[test]
    fn manual_file_review_rejects_redlines_and_root() {
        let tree = fixture();
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let root_p = tree.path_of(tree.root);
        let file_id = tree
            .find_node_by_path(&tree.root_path.join(r"Local\personal.txt"))
            .unwrap();
        let file_item = candidate(&tree, &vals, file_id, true).unwrap();
        assert_eq!(file_item.action, CleanupActionKind::RecycleBin);
        assert_eq!(file_item.tier, RiskTier::Tier2Confirm);
        assert!(candidate(&tree, &vals, tree.root, true).is_none());
        assert!(check_hard_redline(&root_p).is_none());
        assert!(check_hard_redline(Path::new(r"C:\Windows\System32\ntdll.dll")).is_some());
    }

    #[test]
    fn pruning_cleaned_node_updates_ancestors_without_full_rescan() {
        let tree = fixture();
        let mut vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let root_before = vals.size[tree.root as usize];
        let local = tree
            .find_node_by_path(&tree.root_path.join("Local"))
            .unwrap();
        let dumps = tree
            .find_node_by_path(&tree.root_path.join(r"Local\CrashDumps"))
            .unwrap();
        let dump_bytes = vals.size[dumps as usize];
        assert!(dump_bytes > 0);
        prune_values_for_node(&tree, &mut vals, dumps, false);
        assert_eq!(vals.size[dumps as usize], 0);
        assert_eq!(vals.files[dumps as usize], 0);
        assert_eq!(
            vals.size[tree.root as usize],
            root_before.saturating_sub(dump_bytes)
        );
        assert!(vals.size[local as usize] > 0);
    }
}
