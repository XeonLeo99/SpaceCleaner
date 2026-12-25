use super::*;
use space_ai::cleaner::file_identity;
use std::path::Path;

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
    pub(in crate::app) fn refresh_candidates(&mut self) {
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
    pub(in crate::app) fn merge_local_findings(
        &mut self,
        scope: u32,
        e: &assistant::evidence::Evidence,
    ) {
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
}
