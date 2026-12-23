use super::*;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CleanupPage {
    Suggestions,
    Pending,
    History,
    Backups,
}

pub(crate) enum Confirmation {
    Jobs(Vec<CleanupJobItem>),
    Backup {
        manifest: BackupManifest,
        restore: bool,
    },
    Command(OfficialCmd),
}

fn local_action(path: &Path, tier: RiskTier, is_dir: bool) -> CleanupActionKind {
    if tier != RiskTier::Tier0Safe {
        return CleanupActionKind::BackupAndClean;
    }
    if !is_dir {
        return CleanupActionKind::RecycleBin;
    }
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(r"\pip\cache") {
        CleanupActionKind::Official(OfficialCmd::PipCachePurge)
    } else if lower.ends_with(r"\npm-cache") {
        CleanupActionKind::Official(OfficialCmd::NpmCacheClean)
    } else {
        CleanupActionKind::RecycleContents
    }
}

fn candidate(tree: &Tree, vals: &Values, id: u32, manual: bool) -> Option<SelectableCleanupItem> {
    let node = tree.nodes.get(id as usize)?;
    let path = tree.path_of(id);
    if id == tree.root
        || node.is_pseudo()
        || check_hard_redline(&path).is_some()
        || vals.size[id as usize] == 0
    {
        return None;
    }
    let (tier, title, effect, action, source) = if let Some(rule) = classify_path(&path) {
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
            node.name.to_string(),
            "手动选择的文件，请确认无需保留",
            CleanupActionKind::RecycleBin,
            "手动选择",
        )
    } else {
        return None;
    };
    Some(SelectableCleanupItem {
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

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn quick_match(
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

fn validate_jobs(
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

impl SpaceCleanerApp {
    pub(crate) fn center(&mut self, page: CleanupPage) {
        self.tab = MainTab::Cleanup;
        self.cleanup_page = page;
        self.context_menu = None;
        self.active_field = ActiveField::None;
    }
    pub(super) fn refresh_candidates(&mut self) {
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return;
        };
        let report = quick_scan_tree(tree, vals, 10 * 1024 * 1024);
        self.protected_count = report.protected_redline_count;
        let previous = std::mem::take(&mut self.cleanup_items);
        for c in report
            .tier0
            .into_iter()
            .chain(report.tier1)
            .chain(report.tier2)
        {
            if let Some(id) = tree.find_node_by_path(Path::new(&c.path))
                && let Some(item) = candidate(tree, vals, id, false)
            {
                self.cleanup_items.push(item);
            }
        }
        for old in previous.into_iter().filter(|i| i.selected) {
            if let Some(id) = tree.find_node_by_path(Path::new(&old.path))
                && let Some(mut new) = candidate(tree, vals, id, true)
                && new.action == old.action
                && new.tier == old.tier
                && new.bytes == old.bytes
            {
                new.selected = true;
                if let Some(i) = self.cleanup_items.iter_mut().find(|i| i.path == new.path) {
                    i.selected = true;
                } else {
                    self.cleanup_items.push(new);
                }
            }
        }
    }

    // Resolve AI suggestions back to this scan. An AI action is never itself an executable job.
    pub(super) fn accept_suggestions(
        &mut self,
        scope: u32,
        suggestions: Vec<space_ai::client::AiSuggestion>,
    ) {
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return;
        };
        let root = tree.path_of(scope);
        let mut seen = HashSet::new();
        let mut conflicting = HashSet::new();
        for s in &suggestions {
            if let Some(id) = tree.find_node_by_path(Path::new(&s.path))
                && !seen.insert(id)
            {
                conflicting.insert(id);
            }
        }
        for s in suggestions {
            let Some(id) = tree.find_node_by_path(Path::new(&s.path)) else {
                continue;
            };
            let path = tree.path_of(id);
            if !path.starts_with(&root)
                || (id == scope && tree.nodes[id as usize].is_dir())
                || tree.nodes[id as usize].is_pseudo()
                || check_hard_redline(&path).is_some()
            {
                continue;
            }
            let note = format!("{} · {} · {}", path.display(), s.reason, s.side_effect);
            let Some(mut local) = quick_match(tree, vals, scope, id, &s) else {
                self.ai_manual.push(note);
                continue;
            };
            if conflicting.contains(&id)
                || self.ai_matches.iter().any(|p| overlap(Path::new(p), &path))
            {
                self.ai_manual.push(note);
                continue;
            }
            local.source = "AI + 本地规则";
            self.ai_matches.push(local.path.clone());
            if let Some(existing) = self.cleanup_items.iter_mut().find(|i| i.path == local.path) {
                existing.source = local.source;
            } else {
                self.cleanup_items.push(local);
            }
        }
    }

    pub(crate) fn toggle_pending(&mut self, idx: usize) {
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let Some(item) = self.cleanup_items.get(idx) else {
            return;
        };
        let adding = !item.selected;
        if adding
            && self
                .cleanup_items
                .iter()
                .any(|i| i.selected && overlap(Path::new(&i.path), Path::new(&item.path)))
        {
            self.set_notice("待清理中已有父目录或子项，请先移除重叠项目");
            return;
        }
        if adding && let Some(tree) = &self.tree {
            let path = Path::new(&item.path);
            if self.dup_groups.iter().any(|group| {
                group
                    .nodes
                    .iter()
                    .any(|&id| tree.path_of(id).starts_with(path))
                    && group.nodes.iter().all(|&id| {
                        let file = tree.path_of(id);
                        file.starts_with(path)
                            || self
                                .cleanup_items
                                .iter()
                                .any(|i| i.selected && file.starts_with(&i.path))
                    })
            }) {
                self.set_notice("这组重复文件至少要保留一份");
                return;
            }
        }
        self.cleanup_items[idx].selected = adding;
        self.set_notice(if adding {
            "已加入待清理"
        } else {
            "已从待清理移除"
        });
        self.undo_pending = Some(self.cleanup_items[idx].path.clone());
    }
    pub(crate) fn queue_node(&mut self, id: u32) {
        self.context_menu = None;
        if self.cleanup_busy || self.stale_tree || self.active_scan.is_some() {
            return;
        }
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return;
        };
        let Some(item) = candidate(tree, vals, id, true) else {
            self.set_notice("仅可添加未受保护的文件或本地规则识别的清理项目");
            return;
        };
        let idx = self
            .cleanup_items
            .iter()
            .position(|i| i.path == item.path)
            .unwrap_or_else(|| {
                self.cleanup_items.push(item);
                self.cleanup_items.len() - 1
            });
        self.toggle_pending(idx);
    }
    pub(crate) fn review(&mut self, quick: Option<usize>) {
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let Some(tree) = &self.tree else { return };
        let jobs: Vec<_> = self
            .cleanup_items
            .iter()
            .enumerate()
            .filter(|(idx, i)| match quick {
                Some(q) => {
                    *idx == q
                        && i.tier == RiskTier::Tier0Safe
                        && self.ai_matches.contains(&i.path)
                        && self.ai_progress.is_none()
                }
                None => i.selected,
            })
            .map(|(_, i)| CleanupJobItem {
                title: i.title.clone(),
                path: PathBuf::from(&i.path),
                estimated_bytes: i.bytes,
                action: i.action,
                scanned: tree.find_node_by_path(Path::new(&i.path)).map(|id| {
                    let n = &tree.nodes[id as usize];
                    space_ai::cleaner::ScannedTarget {
                        is_dir: n.is_dir(),
                        modified: n.mtime,
                        len: n.apparent,
                    }
                }),
            })
            .collect();
        if let Err(e) = validate_jobs(tree, &jobs, &self.dup_groups) {
            self.set_notice(e);
            return;
        }
        self.running_blockers = detect_running_blockers();
        self.confirmation = Some(Confirmation::Jobs(jobs));
    }
    pub(crate) fn confirm(&mut self) {
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let Some(action) = self.confirmation.take() else {
            return;
        };
        let tx = self.async_tx.clone();
        let jobs = match action {
            Confirmation::Backup { manifest, restore } => {
                self.cleanup_busy = true;
                self.cleanup_progress = Default::default();
                self.set_notice(if restore {
                    "正在恢复备份…"
                } else {
                    "正在删除备份…"
                });
                std::thread::spawn(move || {
                    let result = if restore {
                        restore_backup(&manifest).map(|n| format!("已恢复 {n} 项"))
                    } else {
                        delete_backup(&manifest).map(|_| "已删除备份".to_string())
                    }
                    .map_err(|e| e.to_string());
                    let _ = tx.send(AsyncAiMsg::BackupOpDone {
                        result,
                        drives: list_windows_drives(),
                        backups: list_backups(),
                    });
                });
                return;
            }
            Confirmation::Command(cmd) => vec![CleanupJobItem {
                path: PathBuf::from(r"C:\"),
                estimated_bytes: 0,
                title: cmd.label().to_string(),
                action: CleanupActionKind::Official(cmd),
                scanned: None,
            }],
            Confirmation::Jobs(jobs) => {
                let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
                    return;
                };
                if let Err(e) = validate_jobs(tree, &jobs, &self.dup_groups) {
                    self.set_notice(e);
                    return;
                }
                for job in &jobs {
                    if !tree
                        .find_node_by_path(&job.path)
                        .and_then(|id| candidate(tree, vals, id, true))
                        .is_some_and(|c| c.action == job.action && c.bytes == job.estimated_bytes)
                    {
                        self.set_notice("清理规则或目标已改变，请重新扫描");
                        return;
                    }
                }
                jobs
            }
        };
        self.invalidate_analysis();
        self.cancel_dupes();
        self.cleanup_busy = true;
        self.cleanup_progress = Default::default();
        let progress = self.cleanup_progress.clone();
        std::thread::spawn(move || {
            let report = execute_cleanup_batch(&jobs, &progress);
            let _ = tx.send(AsyncAiMsg::CleanupDone(
                report,
                list_windows_drives(),
                list_backups(),
            ));
        });
    }
    pub(super) fn after_cleanup(&mut self, drives: Vec<DriveInfo>, backups: Vec<BackupManifest>) {
        self.drives = drives;
        self.backups = backups;
        self.cleanup_busy = false;
        self.cached_tree = None;
        self.stale_tree = self.tree.is_some();
        self.rescan();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_ai::client::AiSuggestion;
    use space_core::{model::NodeKind, scan::RawNode};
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
                        "area",
                        vec![
                            node("CrashDumps", vec![node("test.dmp", vec![])]),
                            node("personal.txt", vec![]),
                            node("GPUCache", vec![node("data", vec![])]),
                        ],
                    ),
                    node(
                        "area2",
                        vec![node("CrashDumps", vec![node("dump.dmp", vec![])])],
                    ),
                ],
            ),
            PathBuf::from(r"C:\base"),
        )
    }
    #[test]
    fn ai_cannot_elevate_risk_change_action_or_escape_scope() {
        let tree = fixture();
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let id = |s: &str| tree.find_node_by_path(&tree.root_path.join(s)).unwrap();
        let scope = id("area");
        let dumps = id(r"area\CrashDumps");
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
        for target in [r"area2\CrashDumps", r"area\personal.txt", r"area\GPUCache"] {
            assert_eq!(eligible(scope, id(target), &s), None);
        }
        for action in ["manual", "backup_clean", "pip_purge", "unknown"] {
            s.action = action.into();
            assert_eq!(eligible(scope, dumps, &s), None);
        }
        s.action = "recycle".into();
        s.tier = RiskTier::Tier1Caution;
        assert_eq!(eligible(scope, dumps, &s), None);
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
        let a = job(r"area\CrashDumps\test.dmp");
        let b = job(r"area2\CrashDumps\dump.dmp");
        assert!(validate_jobs(&tree, &[job("area"), a.clone()], &[]).is_err());
        let group = DuplicateGroup {
            nodes: vec![
                tree.find_node_by_path(&a.path).unwrap(),
                tree.find_node_by_path(&b.path).unwrap(),
            ],
            size: 42,
        };
        assert!(validate_jobs(&tree, &[a, b], &[group]).is_err());
    }
}
