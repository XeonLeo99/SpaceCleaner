use super::*;
use space_ai::cleaner::file_identity;
use std::path::Path;

impl SpaceCleanerApp {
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

    pub(super) fn dismissed_path(&self, path: &Path) -> bool {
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

    pub(super) fn open_confirmation_for_indices(&mut self, indices: &[usize]) {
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
        self.confirm_with_recycle(false);
    }

    pub(crate) fn confirm_with_recycle(&mut self, to_recycle: bool) {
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
            Confirmation::Recycle { entries, permanent } => vec![format!(
                "回收站 · {} · {} 项",
                if *permanent { "彻底删除" } else { "还原" },
                entries.len()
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
            Confirmation::Recycle { entries, permanent } => {
                let all_valid = !entries.is_empty()
                    && entries.iter().all(|entry| {
                        self.recycle.entries.contains(entry)
                            && !self.recycle_protected(entry, permanent)
                    });
                if self.recycle.loading || !all_valid {
                    let _ = std::fs::remove_file(log);
                    self.set_notice("所选项目已变化或受到保护，请刷新回收站");
                    return;
                }
                self.cleanup_busy = true;
                self.cleanup_progress = Default::default();
                self.cleanup_progress.total.store(entries.len(), Relaxed);
                self.recycle.working = true;
                self.recycle.feedback = None;
                let count = entries.len();
                self.set_notice(match (permanent, count) {
                    (true, 1) => "正在彻底删除…".into(),
                    (true, n) => format!("正在彻底删除选中的 {n} 个项目…"),
                    (false, 1) => "正在还原…".into(),
                    (false, n) => format!("正在还原选中的 {n} 个项目…"),
                });
                std::thread::spawn(move || {
                    let mut roots: Vec<PathBuf> = entries
                        .iter()
                        .filter_map(|e| Path::new(&e.original_path).ancestors().last())
                        .map(PathBuf::from)
                        .collect();
                    roots.sort();
                    roots.dedup();
                    let total_avail = || -> Option<i128> {
                        if roots.is_empty() {
                            return None;
                        }
                        let mut sum = 0i128;
                        for r in &roots {
                            sum += i128::from(space_core::model::query_fs_space(r)?.avail);
                        }
                        Some(sum)
                    };
                    let before = total_avail();
                    let result = space_ai::cleaner::apply_recycle_items(&entries, permanent)
                        .map(|_| ())
                        .map_err(|e| format!("{e:#}"));
                    let delta = before.zip(total_avail()).map(|(a, b)| b - a);
                    let _ = tx.send(AsyncAiMsg::RecycleOpDone {
                        result,
                        entries,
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
            Confirmation::Jobs(mut jobs) => {
                let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
                    return;
                };
                if let Err(e) = validate_jobs(tree, &jobs, &self.dup_groups) {
                    let _ = std::fs::remove_file(log);
                    self.set_notice(e);
                    return;
                }
                for job in &mut jobs {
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
                    if to_recycle
                        && matches!(
                            job.action,
                            CleanupActionKind::PurgeBuildCache | CleanupActionKind::BackupAndClean
                        )
                    {
                        job.action = CleanupActionKind::RecycleBin;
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
    pub(in crate::app) fn after_cleanup(
        &mut self,
        rescan: bool,
        drives: Vec<DriveInfo>,
        backups: Vec<BackupManifest>,
    ) {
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
        if rescan {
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

    /// Update in-memory cleanup items, duplicate groups, and cached values after
    /// items are removed/relocated so the user stays uninterrupted without a forced rescan.
    pub(in crate::app) fn prune_cleaned_in_memory(
        &mut self,
        outcomes: &[space_ai::cleaner::CleanupItemOutcome],
    ) {
        let cleaned: Vec<(&Path, CleanupActionKind)> = outcomes
            .iter()
            .filter(|o| o.ok)
            .map(|o| (Path::new(&o.path), o.action))
            .collect();
        if cleaned.is_empty() {
            return;
        }
        let old_items = std::mem::take(&mut self.cleanup_items);
        let mut idx_map = vec![None; old_items.len()];
        for (old_i, item) in old_items.into_iter().enumerate() {
            let p = Path::new(&item.path);
            if !cleaned.iter().any(|(cp, _)| p.starts_with(cp)) {
                idx_map[old_i] = Some(self.cleanup_items.len());
                self.cleanup_items.push(item);
            }
        }
        self.assistant.local_review = self
            .assistant
            .local_review
            .iter()
            .filter_map(|&old_i| idx_map.get(old_i).copied().flatten())
            .collect();
        self.assistant.dismissed = self
            .assistant
            .dismissed
            .iter()
            .filter_map(|&(old_i, was_ai)| {
                idx_map.get(old_i).copied().flatten().map(|ni| (ni, was_ai))
            })
            .collect();
        self.ai_matches.retain(|p| {
            let path = Path::new(p);
            !cleaned.iter().any(|(cp, _)| path.starts_with(cp))
        });
        if let Some(active) = self.active_clean_group
            && self.group_stats(active).0 == 0
        {
            self.active_clean_group = None;
        }
        let Some(tree) = self.tree.clone() else {
            return;
        };
        if let (Some(full), Some(vals)) = (&mut self.full_values, &mut self.vals) {
            let full_mut = Arc::make_mut(full);
            let vis_mut = Arc::make_mut(vals);
            for (path, action) in &cleaned {
                if let Some(id) = tree.find_node_by_path(path) {
                    let contents_only = *action == CleanupActionKind::RecycleContents;
                    prune_values_for_node(&tree, full_mut, id, contents_only);
                    prune_values_for_node(&tree, vis_mut, id, contents_only);
                    if !contents_only && self.selected_node == Some(id) {
                        self.selected_node = Some(self.view_root);
                    }
                    self.explorer
                        .multi
                        .retain(|&m| !tree.path_of(m).starts_with(path));
                }
            }
            if tree.free_id != space_core::model::NONE
                && let Some(d) = self
                    .drives
                    .iter()
                    .find(|d| crate::app::workspace::same_scope(&d.root, &tree.root_path))
            {
                let free_idx = tree.free_id as usize;
                if free_idx < vis_mut.size.len() {
                    let old_free = vis_mut.size[free_idx];
                    vis_mut.size[free_idx] = d.avail;
                    let r = tree.root as usize;
                    if r < vis_mut.size.len() {
                        vis_mut.size[r] = vis_mut.size[r]
                            .saturating_sub(old_free)
                            .saturating_add(d.avail);
                    }
                }
            }
            for item in &mut self.cleanup_items {
                if (item.node as usize) < full_mut.size.len() {
                    item.bytes = full_mut.size[item.node as usize];
                }
            }
            self.scans
                .sync_after_cleanup(&tree, full, vals, &self.cleanup_items);
        }
        self.dup_groups.retain_mut(|g| {
            g.nodes.retain(|&id| {
                let p = tree.path_of(id);
                !cleaned.iter().any(|(cp, _)| p.starts_with(cp))
            });
            g.nodes.len() >= 2
        });
        self.ranking_cache = None;
        self.explorer.list_key = None;
        self.vals_ver = self.vals_ver.wrapping_add(1);
    }
}
