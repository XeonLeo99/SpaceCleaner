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
