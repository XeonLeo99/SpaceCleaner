use super::*;
use space_ai::cleaner::file_identity;
use std::path::Path;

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
        entry: space_ai::cleaner::RecycleEntry,
        permanent: bool,
    },
}

fn local_action(path: &Path, tier: RiskTier, is_dir: bool) -> CleanupActionKind {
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

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn same_selection(old: &SelectableCleanupItem, new: &SelectableCleanupItem) -> bool {
    old.identity.is_some()
        && old.action == new.action
        && old.tier == new.tier
        && old.bytes == new.bytes
        && old.modified == new.modified
        && old.created == new.created
        && old.path == new.path
        && file_identity(Path::new(&new.path)).ok() == old.identity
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

#[derive(PartialEq, Debug)]
enum Endorsement {
    Local,
    Agreed,
    Conflict,
}

fn endorsement(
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

fn verify_retained_copies(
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

impl SpaceCleanerApp {
    pub(crate) fn dismiss_finding(&mut self, idx: usize) {
        let Some(item) = self.cleanup_items.get(idx) else {
            return;
        };
        if self.cleanup_busy
            || self.active_scan.is_some()
            || self.stale_tree
            || self.confirmation.is_some()
            || !(self.assistant.local_review.contains(&idx) || self.ai_matches.contains(&item.path))
        {
            return;
        }
        let path = Path::new(&item.path);
        if self
            .cleanup_items
            .iter()
            .enumerate()
            .any(|(i, c)| i != idx && c.selected && overlap(Path::new(&c.path), path))
        {
            self.set_notice("已有父目录或子项在待清理中，请先移出重叠项目");
            return;
        }
        self.assistant
            .dismissed
            .push((idx, self.ai_matches.contains(&item.path)));
        self.assistant.local_review.retain(|&i| i != idx);
        self.ai_matches.retain(|p| p != &item.path);
        self.explorer.ai.remove(&item.node);
        self.undo_pending = None;
        self.cleanup_items[idx].selected = false;
        self.cleanup_items[idx].identity = None;
        self.set_notice("本次报告已保留此项，可撤销");
    }
    pub(crate) fn restore_finding(&mut self) {
        let Some((idx, quick)) = self.assistant.dismissed.pop() else {
            return;
        };
        let Some(item) = self.cleanup_items.get(idx) else {
            return;
        };
        if self.blocked(Path::new(&item.path)) || !self.retention_allows(idx) {
            self.set_notice("当前保留条件已排除此项");
            return;
        }
        if quick {
            self.ai_matches.insert(0, item.path.clone());
        } else {
            self.assistant.local_review.insert(0, idx);
        }
        self.explorer.ai.insert(item.node);
        self.set_notice("已恢复建议，请重新选择需要处理的项目");
    }

    pub(crate) fn center(&mut self, page: CleanupPage) {
        self.tab = MainTab::Cleanup;
        self.cleanup_page = page;
        if page == CleanupPage::Recycle {
            self.reload_recycle_bin();
        }
        self.context_menu = None;
        self.active_field = ActiveField::None;
    }
    pub(super) fn refresh_candidates(&mut self) {
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return;
        };
        let Some((protected_count, items)) = self.scans.candidates(tree) else {
            return;
        };
        self.protected_count = protected_count;
        self.insights.plan = None;
        self.insights.invalidated.clear();
        let previous = std::mem::take(&mut self.cleanup_items);
        // The immutable scan owns validated templates. Always reapply live
        // exclusions and never carry selections/identities in the template.
        self.cleanup_items = items
            .iter()
            .filter(|c| !self.blocked(Path::new(&c.path)))
            .cloned()
            .collect();
        for old in previous.into_iter().filter(|i| i.selected) {
            if self.blocked(Path::new(&old.path)) {
                self.insights.invalidated.push(old.path);
                continue;
            }
            if let Some(id) = tree.find_node_by_path(Path::new(&old.path))
                && let Some(mut new) = candidate(tree, vals, id, true)
                && same_selection(&old, &new)
            {
                new.selected = true;
                new.identity = old.identity;
                if let Some(i) = self.cleanup_items.iter_mut().find(|i| i.path == new.path) {
                    i.selected = true;
                    i.identity = old.identity;
                } else {
                    self.cleanup_items.push(new);
                }
            } else {
                self.insights.invalidated.push(old.path);
            }
        }
        let has_open_items = self
            .open_clean_groups
            .iter()
            .any(|&g| self.group_stats(g).0 > 0);
        if !has_open_items
            && let Some(first) = smart_clean::CleanGroup::ALL
                .into_iter()
                .find(|&g| self.group_stats(g).0 > 0)
        {
            self.open_clean_groups.insert(first);
        }
    }

    // Local eligibility does not depend on a provider emitting JSON. A model
    // can endorse an existing action, never create one or lower its risk.
    pub(super) fn merge_local_findings(&mut self, scope: u32, e: &assistant::evidence::Evidence) {
        let (Some(tree), Some(vals), Some(report)) =
            (&self.tree, &self.full_values, &self.assistant.current)
        else {
            return;
        };
        let mut counted = Vec::<PathBuf>::new();
        self.assistant.filtered = 0;
        for local in &e.candidates {
            let path = Path::new(&local.path);
            let focused_dir = tree.nodes[local.node as usize].is_dir()
                && (scope == local.node || report.selected.iter().any(|p| p == path));
            if !tree.subtree(scope).contains(&local.node)
                || tree.path_of(local.node) != path
                || (focused_dir && !local.focused_review())
                || self.blocked(path)
                || !report.permits(path)
                || counted.iter().any(|p| overlap(p, path))
            {
                self.assistant.filtered += 1;
                continue;
            }
            let idx = if let Some(i) = self.cleanup_items.iter().position(|i| i.node == local.node)
            {
                i
            } else {
                self.cleanup_items.push(local.clone());
                self.cleanup_items.len() - 1
            };
            if !self.retention_allows(idx) {
                self.assistant.filtered += 1;
                continue;
            }
            counted.push(path.to_owned());
            if local.tier == RiskTier::Tier0Safe && !focused_dir {
                match endorsement(tree, vals, scope, local, &report.hits) {
                    Endorsement::Local => {}
                    Endorsement::Agreed => self.cleanup_items[idx].source = "AI + 本地规则",
                    Endorsement::Conflict => {
                        self.ai_manual.insert(local.node);
                        self.assistant.local_review.push(idx);
                        continue;
                    }
                }
                self.ai_matches.push(local.path.clone());
            } else if local.tier != RiskTier::Redline {
                self.assistant.local_review.push(idx);
            }
            self.explorer.ai.insert(local.node);
        }
        // A provider can order pre-checked manual reviews. It cannot turn
        // these into shortcuts or select files on the user's behalf.
        self.assistant.local_review.sort_by_key(|&i| {
            report
                .review_rank(&self.cleanup_items[i])
                .unwrap_or(usize::MAX)
        });
    }

    pub(crate) fn can_batch_copies(&self, g: &DuplicateGroup) -> bool {
        let Some(tree) = &self.tree else {
            return false;
        };
        g.nodes.len() <= 50
            && g.nodes.iter().all(|&id| {
                let n = &tree.nodes[id as usize];
                let Some((_, ext)) = n.lname().rsplit_once('.') else {
                    return false;
                };
                if !matches!(
                    ext,
                    "jpg"
                        | "jpeg"
                        | "png"
                        | "webp"
                        | "heic"
                        | "gif"
                        | "mov"
                        | "mp4"
                        | "avi"
                        | "mkv"
                        | "mp3"
                        | "flac"
                        | "wav"
                        | "zip"
                        | "7z"
                        | "iso"
                        | "rar"
                        | "pdf"
                        | "tmp"
                        | "crdownload"
                ) {
                    return false;
                }
                let path = tree.path_of(id);
                !self.blocked(&path)
                    && opportunities::ordinary_location(&path).is_some()
                    && space_ai::rules::eligible_node(tree, id)
                    && !self.insights.inventory.as_ref().is_some_and(|inv| {
                        inv.locations
                            .installed
                            .iter()
                            .any(|&(dir, _)| tree.subtree(dir).contains(&id))
                    })
            })
    }
    pub(crate) fn keep_duplicate(&mut self, group: usize, keep: u32) {
        let Some(g) = self.dup_groups.get(group) else {
            return;
        };
        let Some(tree) = &self.tree else {
            return;
        };
        if !self.can_batch_copies(g)
            || !g.nodes.contains(&keep)
            || self.active_dupes.is_some()
            || self.active_scan.is_some()
            || self.stale_tree
            || self.cleanup_busy
        {
            return;
        }
        let path = tree.path_of(keep);
        if self
            .cleanup_items
            .iter()
            .any(|i| i.selected && path.starts_with(&i.path))
        {
            self.set_notice("这份文件已在待清理范围中，请先移出");
            return;
        }
        // Explicit keeper, never infer one from path or timestamps. Restrict
        // batching to single-file recycling, not catalog commands or backups.
        let ids: Vec<_> = g.nodes.iter().copied().filter(|&id| id != keep).collect();
        let total = g.nodes.len() - 1;
        let mut added = 0;
        for id in ids {
            if self
                .cleanup_items
                .iter()
                .any(|i| i.node == id && i.selected)
            {
                continue;
            }
            self.queue_node(id);
            if self
                .cleanup_items
                .iter()
                .any(|i| i.node == id && i.selected)
            {
                added += 1;
            }
        }
        self.set_notice(format!(
            "保留所选副本 · 加入 {added} 份 · 已选或跳过 {} 份",
            total - added
        ));
    }

    pub(crate) fn set_pending_item(
        &mut self,
        idx: usize,
        adding: bool,
    ) -> Result<(), &'static str> {
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return Err("当前操作忙或扫描已过期");
        }
        let Some(item) = self.cleanup_items.get(idx) else {
            return Err("项目不存在");
        };
        if item.selected == adding {
            return Ok(());
        }
        if adding && self.blocked(Path::new(&item.path)) {
            return Err("该路径被保护或已忽略");
        }
        if adding && self.dismissed_path(Path::new(&item.path)) {
            return Err("本次报告已保留该范围，请先撤销保留");
        }
        if adding && !self.retention_allows(idx) {
            return Err("已按保留条件排除。如需调整，请打开「规划」。");
        }
        if adding
            && self
                .cleanup_items
                .iter()
                .any(|i| i.selected && overlap(Path::new(&i.path), Path::new(&item.path)))
        {
            return Err("待清理中已有父目录或子项，请先移除重叠项目");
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
                return Err("这组重复文件至少要保留一份");
            }
        }
        let identity = if adding {
            match file_identity(Path::new(&item.path)) {
                Ok(identity) => Some(identity),
                Err(_) => return Err("无法核对文件身份，已跳过"),
            }
        } else {
            None
        };
        self.cleanup_items[idx].identity = identity;
        self.cleanup_items[idx].selected = adding;
        Ok(())
    }

    pub(crate) fn toggle_pending(&mut self, idx: usize) {
        let Some(item) = self.cleanup_items.get(idx) else {
            return;
        };
        let adding = !item.selected;
        match self.set_pending_item(idx, adding) {
            Ok(()) => {
                self.set_notice(if adding {
                    "已加入待清理"
                } else {
                    "已从待清理移除"
                });
                self.undo_pending = Some(self.cleanup_items[idx].path.clone());
            }
            Err(msg) => {
                self.set_notice(msg);
            }
        }
    }
    pub(crate) fn queue_node(&mut self, id: u32) {
        self.context_menu = None;
        if self.cleanup_busy || self.stale_tree || self.active_scan.is_some() {
            return;
        }
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return;
        };
        if self.blocked(&tree.path_of(id)) {
            self.set_notice("该路径被保护或已忽略");
            return;
        }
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
        match quick {
            Some(idx) => self.review_by_index(idx),
            None => {
                let indices: Vec<_> = self
                    .cleanup_items
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| i.selected)
                    .map(|(idx, _)| idx)
                    .collect();
                self.open_confirmation_for_indices(&indices);
            }
        }
    }

    pub(crate) fn has_other_ntfs_drive(&self, path: &Path) -> bool {
        let Some(src_letter) = path.to_string_lossy().chars().next() else {
            return false;
        };
        if !path
            .to_string_lossy()
            .as_bytes()
            .get(1)
            .is_some_and(|&b| b == b':')
        {
            return false;
        }
        let src_ntfs = self.drives.iter().any(|d| {
            d.letter.eq_ignore_ascii_case(&src_letter) && d.fs_name.eq_ignore_ascii_case("NTFS")
        });
        src_ntfs
            && self.drives.iter().any(|d| {
                !d.letter.eq_ignore_ascii_case(&src_letter)
                    && d.fs_name.eq_ignore_ascii_case("NTFS")
            })
    }

    pub(crate) fn can_junction_relocate(&self, id: u32) -> bool {
        let Some(tree) = &self.tree else {
            return false;
        };
        let Some(vals) = &self.full_values else {
            return false;
        };
        let Some(node) = tree.nodes.get(id as usize) else {
            return false;
        };
        if id == tree.root || !node.is_dir() || node.is_pseudo() || vals.size[id as usize] == 0 {
            return false;
        }
        let path = tree.path_of(id);
        !self.blocked(&path)
            && space_ai::rules::check_junction_eligible(&path).is_ok()
            && self.has_other_ntfs_drive(&path)
    }

    pub(crate) fn review_junction_node(&mut self, id: u32) {
        self.context_menu = None;
        if self.ai_progress.is_some() {
            self.set_notice("请先完成当前分析");
            return;
        }
        if self.scans.restored {
            self.set_notice("这是缓存的扫描结果，请先按 F5 刷新后复核目录");
            return;
        }
        if self.active_dupes.is_some() {
            self.set_notice("查重仍在进行，请等待副本核验完成");
            return;
        }
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return;
        };
        let path = tree.path_of(id);
        if id == tree.root || !tree.nodes[id as usize].is_dir() || self.blocked(&path) {
            self.set_notice("该目录受保护或不支持跨盘软链接迁移");
            return;
        }
        if let Err(reason) = space_ai::rules::check_junction_eligible(&path) {
            self.set_notice(reason);
            return;
        }
        if !self.has_other_ntfs_drive(&path) {
            self.set_notice("需要至少另一块 NTFS 磁盘才能迁移并建立系统软链接");
            return;
        }
        let n = &tree.nodes[id as usize];
        let identity = match file_identity(&path) {
            Ok(id) => id,
            Err(e) => {
                self.set_notice(format!("无法核对目录身份或目录已是软链接：{e}"));
                return;
            }
        };
        let job = CleanupJobItem {
            title: format!("{} · 跨盘软链接", n.name()),
            path,
            estimated_bytes: vals.size[id as usize],
            action: CleanupActionKind::MoveAndJunction,
            scanned: Some(space_ai::cleaner::ScannedTarget {
                is_dir: true,
                modified: n.mtime,
                len: n.apparent,
                identity: Some(identity),
            }),
        };
        if let Err(e) = validate_jobs(tree, std::slice::from_ref(&job), &self.dup_groups) {
            self.set_notice(e);
            return;
        }
        self.running_blockers = space_ai::cleaner::job_blockers(std::slice::from_ref(&job));
        self.confirmation = Some(Confirmation::Jobs(vec![job]));
    }

    pub(crate) fn review_by_index(&mut self, idx: usize) {
        self.context_menu = None;
        if self.ai_progress.is_some() {
            self.set_notice("请先完成当前分析");
            return;
        }
        let Some(item) = self.cleanup_items.get(idx) else {
            return;
        };
        let path = Path::new(&item.path);
        if self.blocked(path) || check_hard_redline(path).is_some() {
            self.set_notice("该路径受保护或已被忽略");
            return;
        }
        self.open_confirmation_for_indices(&[idx]);
    }

    fn dismissed_path(&self, path: &Path) -> bool {
        self.assistant.dismissed.iter().any(|&(i, _)| {
            self.cleanup_items
                .get(i)
                .is_some_and(|c| overlap(Path::new(&c.path), path))
        })
    }

    pub(crate) fn report_recyclable(&self, id: u32) -> bool {
        let (Some(tree), Some(vals), Some(report)) =
            (&self.tree, &self.full_values, &self.assistant.current)
        else {
            return false;
        };
        if tree.nodes.get(id as usize).is_none_or(|node| node.is_dir()) {
            return false;
        }
        let Some(item) = candidate(tree, vals, id, true) else {
            return false;
        };
        let path = Path::new(&item.path);
        item.action == CleanupActionKind::RecycleBin
            && path.starts_with(&report.path)
            && !self.blocked(path)
            && !self.dismissed_path(path)
            && report.accepts(&item, self.insights.inventory.as_ref())
    }

    pub(crate) fn review_manual_node(&mut self, id: u32) {
        if self.scans.restored {
            self.set_notice("这是缓存的扫描结果，请先按 F5 刷新后复核清理项");
            return;
        }
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return;
        };
        let path = tree.path_of(id);
        if id == tree.root || self.blocked(&path) || check_hard_redline(&path).is_some() {
            self.set_notice("该路径受保护或不可直接清理");
            return;
        }
        let Some(item) = candidate(tree, vals, id, true) else {
            self.set_notice("仅可从此处直接确认单文件或已识别的缓存目录");
            return;
        };
        let idx = if let Some(existing) = self
            .cleanup_items
            .iter()
            .position(|i| Path::new(&i.path) == Path::new(&item.path))
        {
            existing
        } else {
            self.cleanup_items.push(item);
            self.cleanup_items.len() - 1
        };
        self.review_by_index(idx);
    }

    pub(crate) fn review_rebuildable(&mut self) {
        if self.ai_progress.is_some() {
            self.set_notice("请先完成当前分析");
            return;
        }
        let indices: Vec<_> = self
            .assistant
            .local_review
            .iter()
            .copied()
            .filter(|&idx| {
                self.cleanup_items.get(idx).is_some_and(|i| {
                    let path = Path::new(&i.path);
                    i.rebuildable() && !self.blocked(path) && check_hard_redline(path).is_none()
                })
            })
            .collect();
        if indices.is_empty() {
            self.set_notice("当前没有可直接清理的可重建缓存");
            return;
        }
        self.open_confirmation_for_indices(&indices);
    }

    fn open_confirmation_for_indices(&mut self, indices: &[usize]) {
        if self.scans.restored {
            self.set_notice("这是缓存的扫描结果，请先按 F5 刷新后复核清理项");
            return;
        }
        if self.active_dupes.is_some() {
            self.set_notice("查重仍在进行，请等待副本核验完成");
            return;
        }
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let Some(tree) = &self.tree else { return };
        if indices.iter().any(|&idx| {
            self.cleanup_items
                .get(idx)
                .is_none_or(|item| self.dismissed_path(Path::new(&item.path)))
        }) {
            self.set_notice("本次报告已保留该范围，请先撤销保留");
            return;
        }
        if indices
            .iter()
            .any(|&idx| idx < self.cleanup_items.len() && !self.retention_allows(idx))
        {
            self.set_notice("选项与当前保留条件冲突，请移除对应项目或重新规划。");
            return;
        }
        let jobs: Vec<_> = indices
            .iter()
            .filter_map(|&idx| self.cleanup_items.get(idx))
            .map(|i| CleanupJobItem {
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
                        identity: if i.selected {
                            i.identity
                        } else {
                            file_identity(Path::new(&i.path)).ok()
                        },
                    }
                }),
            })
            .collect();
        if jobs.is_empty() {
            self.set_notice("请先选择要处理的项目");
            return;
        }
        if jobs
            .iter()
            .any(|job| job.scanned.as_ref().and_then(|s| s.identity).is_none())
        {
            self.set_notice("无法核对文件身份，请刷新后重新选择");
            return;
        }
        if let Err(e) = validate_jobs(tree, &jobs, &self.dup_groups) {
            self.set_notice(e);
            return;
        }
        self.running_blockers = space_ai::cleaner::job_blockers(&jobs);
        self.confirmation = Some(Confirmation::Jobs(jobs));
    }
    pub(crate) fn confirm(&mut self) {
        if !self.interrupted.is_empty() {
            self.confirmation = None;
            self.center(CleanupPage::History);
            self.set_notice("请先核对上次中断的操作");
            return;
        }
        if self.elev_busy {
            return;
        }
        if self.cleanup_busy
            || self.active_scan.is_some()
            || (self.stale_tree && !matches!(self.confirmation, Some(Confirmation::Recycle { .. })))
        {
            return;
        }
        let Some(action) = self.confirmation.take() else {
            return;
        };
        let tx = self.async_tx.clone();
        let log = space_core::elevation::app_data_dir().join("operation.pending");
        let intent = match &action {
            Confirmation::Jobs(jobs) => jobs
                .iter()
                .map(|j| j.path.display().to_string())
                .collect::<Vec<_>>(),
            Confirmation::Recycle { entry, permanent } => vec![format!(
                "回收站 · {} · {}",
                if *permanent { "彻底删除" } else { "还原" },
                entry.name
            )],
            Confirmation::Command(c) => vec![c.label().into()],
            Confirmation::Backup { manifest, .. } => vec![manifest.id.clone()],
            Confirmation::Junction { manifest } => vec![format!("软链接迁回 · {}", manifest.id)],
        };
        if let Err(e) = write_private("operation.pending", &intent) {
            self.set_notice(format!("无法记录文件操作，已停止：{e}"));
            return;
        }
        let jobs = match action {
            Confirmation::Junction { manifest } => {
                if overlaps(
                    Path::new(&manifest.original_path),
                    &self.persisted.prefs.protected,
                ) {
                    let _ = std::fs::remove_file(log);
                    self.set_notice("原路径已被加入保护范围");
                    return;
                }
                self.cleanup_busy = true;
                self.cleanup_progress = Default::default();
                let progress = self.cleanup_progress.clone();
                self.set_notice("正在将数据迁回原盘并解除软链接…");
                std::thread::spawn(move || {
                    let result = restore_junction(&manifest, &progress)
                        .map(|bytes| format!("已迁回原盘并解除软链接（{}）", format_bytes(bytes)))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(AsyncAiMsg::JunctionOpDone {
                        result,
                        drives: list_windows_drives(),
                        junctions: list_junctions(),
                    });
                });
                return;
            }
            Confirmation::Backup { manifest, restore } => {
                if restore
                    && manifest.items.iter().any(|i| {
                        overlaps(Path::new(&i.original_path), &self.persisted.prefs.protected)
                    })
                {
                    let _ = std::fs::remove_file(log);
                    self.set_notice("恢复目标包含受保护路径");
                    return;
                }
                self.cleanup_busy = true;
                self.cleanup_progress = Default::default();
                let conflict = self.conflict;
                let progress = self.cleanup_progress.clone();
                self.set_notice(if restore {
                    "正在恢复备份…"
                } else {
                    "正在删除备份…"
                });
                std::thread::spawn(move || {
                    let result = if restore {
                        restore_backup(&manifest, conflict, &progress)
                            .map(|n| format!("已恢复 {n} 个文件"))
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
            Confirmation::Recycle { entry, permanent } => {
                if self.recycle.loading
                    || !self.recycle.entries.contains(&entry)
                    || self.recycle_protected(&entry, permanent)
                {
                    let _ = std::fs::remove_file(log);
                    self.set_notice("项目已变化或受到保护，请刷新回收站");
                    return;
                }
                self.cleanup_busy = true;
                self.cleanup_progress = Default::default();
                self.cleanup_progress.total.store(1, Relaxed);
                self.recycle.working = true;
                self.recycle.feedback = None;
                self.set_notice(if permanent {
                    "正在彻底删除…"
                } else {
                    "正在还原…"
                });
                std::thread::spawn(move || {
                    let root = Path::new(&entry.original_path).ancestors().last();
                    let available = || {
                        root.and_then(space_core::model::query_fs_space)
                            .map(|space| i128::from(space.avail))
                    };
                    let before = available();
                    let result = space_ai::cleaner::apply_recycle_item(&entry, permanent)
                        .map_err(|e| format!("{e:#}"));
                    let delta = before.zip(available()).map(|(a, b)| b - a);
                    let _ = tx.send(AsyncAiMsg::RecycleOpDone {
                        result,
                        entry,
                        permanent,
                        drives: list_windows_drives(),
                        delta,
                    });
                });
                return;
            }
            Confirmation::Command(cmd) => {
                if !self.persisted.prefs.protected.is_empty()
                    || self.has_retention()
                    || !self.persisted.prefs.ignored.is_empty()
                    || !self.duplicate_guards.is_empty()
                {
                    let _ = std::fs::remove_file(log);
                    self.set_notice("独立命令无法核对保护目录及副本，请从具体缓存项发起");
                    return;
                }
                vec![CleanupJobItem {
                    path: PathBuf::from(r"C:\"),
                    estimated_bytes: 0,
                    title: cmd.label().to_string(),
                    action: CleanupActionKind::Official(cmd),
                    scanned: None,
                }]
            }
            Confirmation::Jobs(jobs) => {
                let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
                    return;
                };
                if let Err(e) = validate_jobs(tree, &jobs, &self.dup_groups) {
                    let _ = std::fs::remove_file(log);
                    self.set_notice(e);
                    return;
                }
                for job in &jobs {
                    if self.blocked(&job.path) {
                        let _ = std::fs::remove_file(log);
                        self.set_notice("路径已受保护或被忽略，请重新扫描");
                        return;
                    }
                    if let Some(idx) = self
                        .cleanup_items
                        .iter()
                        .position(|i| Path::new(&i.path) == job.path)
                        && !self.retention_allows(idx)
                    {
                        let _ = std::fs::remove_file(log);
                        self.set_notice("路径受当前保留条件限制，请重新核对");
                        return;
                    }
                    if job.action == CleanupActionKind::MoveAndJunction {
                        let valid_dir = tree.find_node_by_path(&job.path).is_some_and(|id| {
                            id != tree.root
                                && tree.nodes[id as usize].is_dir()
                                && vals.size[id as usize] == job.estimated_bytes
                        }) && space_ai::rules::check_junction_eligible(&job.path)
                            .is_ok();
                        if !valid_dir {
                            let _ = std::fs::remove_file(log);
                            self.set_notice("目录已变化或不符合跨盘软链接条件，请重新扫描");
                            return;
                        }
                    } else if !tree
                        .find_node_by_path(&job.path)
                        .and_then(|id| candidate(tree, vals, id, true))
                        .is_some_and(|c| c.action == job.action && c.bytes == job.estimated_bytes)
                    {
                        let _ = std::fs::remove_file(log);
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
        let groups = self.duplicate_guards.clone();
        let scan = self.tree.clone();
        std::thread::spawn(move || {
            if let Err(err) = verify_retained_copies(&jobs, &groups) {
                let _ = tx.send(AsyncAiMsg::CleanupRejected(err));
                return;
            }
            let report = execute_scanned_batch(&jobs, &progress, scan.as_deref());
            let _ = tx.send(AsyncAiMsg::CleanupDone(
                report,
                list_windows_drives(),
                list_backups(),
            ));
        });
    }
    pub(super) fn after_cleanup(&mut self, drives: Vec<DriveInfo>, backups: Vec<BackupManifest>) {
        self.recycle.invalidate();
        self.insights.plan = None;
        self.drives = drives;
        self.backups = backups;
        self.junctions = list_junctions();
        self.cleanup_busy = false;
        self.close_pending = false;
        let _ =
            std::fs::remove_file(space_core::elevation::app_data_dir().join("operation.pending"));
        self.scans.clear_inactive();
        self.scans = Default::default();
        if let Some(scan) = self.background_scan.take() {
            scan.progress.cancel.store(true, Relaxed);
        }
        self.stale_tree = self.tree.is_some();
        if !self.quit_when_done {
            self.rescan();
        }
    }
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
}
