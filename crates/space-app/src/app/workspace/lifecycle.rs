use super::super::*;
use super::*;

impl SpaceCleanerApp {
    pub(in crate::app) fn update_timeline(
        &mut self,
        tree: std::sync::Weak<Tree>,
        result: Result<Vec<space_ai::timeline::Sample>, String>,
    ) {
        let Some(tree) = tree.upgrade() else {
            return;
        };
        let Some(scan) = self
            .scans
            .current
            .iter_mut()
            .chain(self.scans.recent.iter_mut().map(|s| &mut s.scan))
            .find(|s| Arc::ptr_eq(&s.tree, &tree))
        else {
            return;
        };
        match result {
            Ok(mut rows) => {
                // Multiple scans can finish within the same second. The
                // visible point always represents the actual installed scan.
                rows.retain(|s| s.time < scan.finished);
                rows.extend(scan.timeline.last().cloned());
                scan.timeline = Arc::new(rows);
            }
            Err(e) => scan.history_error = Some(e),
        }
        if self
            .tree
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &tree))
        {
            self.trends.rows = scan.timeline.clone();
            self.trends.history_error = scan.history_error.clone();
        }
    }
    pub(in crate::app) fn poll_background_tasks(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = self.cleanup_busy;
        if self
            .toast_until
            .is_some_and(|until| std::time::Instant::now() >= until)
        {
            self.toast_until = None;
            changed = true;
        }

        if let Some(scan) = &self.background_scan {
            match scan.rx.try_recv() {
                Ok(Ok(prepared)) => {
                    let cancelled = scan.progress.cancel.load(Relaxed);
                    self.background_scan = None;
                    if !cancelled {
                        self.scans
                            .finish_background(prepared, self.async_tx.clone());
                    }
                    changed = true;
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.background_scan = None;
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(scan) = &self.active_scan {
            match scan.rx.try_recv() {
                Ok(result) => {
                    let elapsed = scan.started.elapsed().as_secs_f32();
                    let target = scan.target.clone();
                    let analyze = scan.analyze;
                    let plan_question = scan.plan_question.clone();
                    let cancelled = scan.progress.cancel.load(Relaxed);
                    self.active_scan = None;
                    if cancelled {
                        self.set_notice("已停止扫描，已丢弃未完成的结果");
                    } else if let Err(err) = result {
                        self.set_notice(err);
                    } else if let Ok(prepared) = result {
                        self.install_tree(prepared.accept(self.async_tx.clone()), false);
                        let mode_tag = if self.last_used_mft {
                            "NTFS MFT"
                        } else {
                            "并行遍历"
                        };
                        if self.toast_until.is_none() {
                            self.status_notice = Some(format!(
                                "{} · {} 个文件 · {mode_tag} · {elapsed:.2}s{}",
                                target.display(),
                                space_core::model::format_count(
                                    self.full_values.as_ref().unwrap().files
                                        [self.view_root as usize]
                                        .into()
                                ),
                                if self.scan_errors.total == 0 {
                                    String::new()
                                } else {
                                    format!(" · {}", self.scan_errors)
                                }
                            ));
                        }
                        if let Some(question) = plan_question {
                            self.local_message(&question, true);
                        } else if analyze {
                            self.analyze(self.tree.as_ref().unwrap().root, false);
                        }
                    }
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    changed = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active_scan = None;
                    self.set_notice("扫描线程意外退出");
                    changed = true;
                }
            }
        }

        if let Some(dupes) = &self.active_dupes {
            match dupes.rx.try_recv() {
                Ok((groups, guards)) => {
                    self.duplicate_guards.extend(guards);
                    self.dup_scope = Some(dupes.scope);
                    let elapsed = dupes.started.elapsed().as_secs_f32();
                    self.dup_limit = 25;
                    let unreadable = dupes.progress.unreadable.load(Relaxed);
                    self.expanded_dupes.clear();
                    self.active_dupes = None;
                    let total_wasted: u64 = groups.iter().map(|g| g.wasted_bytes()).sum();
                    self.set_notice(format!(
                        "查重完成 · {elapsed:.1} 秒 · {} 组，最多可节省 {} · 跳过 {unreadable} 项",
                        groups.len(),
                        format_bytes(total_wasted)
                    ));
                    self.dup_groups = groups;
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    changed = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active_dupes = None;
                    changed = true;
                }
            }
        }

        while let Ok(msg) = self.async_rx.try_recv() {
            self.handle_async_ai_msg(msg, cx);
            changed = true;
        }
        if self.ai_progress.is_some() {
            changed = true;
        }

        changed
    }

    fn install_tree(&mut self, entry: CachedScope, restored: bool) {
        let CachedScope { scan, mut view } = entry;
        let target = scan.tree.root_path.clone();
        let mut previous = self.scans.current.replace(scan.clone());
        let replaced = self.scans.take(&target);
        self.scans.restored = restored;
        self.detach_analysis();
        self.assistant.generation += 1;
        self.explorer.split_drag = None;
        self.show_drives = false;
        self.cancel_dupes();
        self.context_menu = None;
        self.confirmation = None;
        self.hovered_node = None;
        self.last_click = None;
        // The layout and ranking keys are local to a view, as is vals_ver.
        self.treemap_state = Default::default();
        self.ranking_cache = Default::default();
        // An interrupted view never gets cached under a query it didn't finish.
        if self.view_jobs.filtering() {
            self.vals = None;
        }
        self.view_jobs.invalidate();
        self.expanded_ver = self.expanded_ver.wrapping_add(1);

        let old_tree = self.tree.replace(scan.tree.clone());
        if let Some(old) = old_tree
            .as_ref()
            .filter(|t| same_scope(&t.root_path, &target))
        {
            let mut outgoing = SavedView::new(&scan);
            outgoing.swap_with(self);
            view.inherit_preferences(outgoing, old, &scan.tree);
            view.swap_with(self);
        } else {
            if self.active_field == ActiveField::Filter {
                self.active_field = ActiveField::None;
                self.edit = Default::default();
            }
            if let Some(old) = &old_tree {
                let picked: Vec<_> = self
                    .cleanup_items
                    .drain(..)
                    .filter(|i| i.selected)
                    .collect();
                if !picked.is_empty() {
                    self.parked.insert(old.root_path.clone(), picked);
                }
            }
            // The sidebar can also explicitly rescan an inactive drive.
            if let Some(old) = replaced {
                view.inherit_preferences(old.view, &old.scan.tree, &scan.tree);
                retire_scan(old.scan);
            }
            view.swap_with(self);
            if !self.stale_tree
                && let Some(scan) = previous.take()
                && old_tree
                    .as_ref()
                    .is_some_and(|old| Arc::ptr_eq(old, &scan.tree))
            {
                self.scans.remember(CachedScope { scan, view });
            }
            self.cleanup_items = self.parked.remove(&target).unwrap_or_default();
        }
        self.stale_tree = false;
        self.scan_errors = scan.errors;
        self.last_used_mft = scan.mft;
        self.full_values = Some(scan.full);
        let unfinished = self.vals.is_none();
        if unfinished {
            self.vals = Some(scan.visible.clone());
        }
        if (!self.scans.restored || unfinished)
            && (self.explorer.logical
                || self.filter_idx.is_some()
                || !self.applied_query.is_empty())
        {
            self.recompute_values();
        }
        self.refresh_candidates();
        self.persisted.recent_paths.retain(|p| *p != target);
        self.persisted.recent_paths.insert(0, target.clone());
        self.persisted.recent_paths.truncate(5);
        let _ = save_config(&self.persisted);
        self.insights.inventory = Some(scan.inventory);
        self.insights.show_unassigned = false;
        self.insights.installed_limit = 12;
        drop(old_tree);
        if let Some(old) = previous {
            retire_scan(old);
        }
        self.insights.expanded = None;
        self.insights.dialogue = Default::default();
        self.trends
            .install(scan.timeline, scan.history_error, scan.finished);
        if self.tab == MainTab::Cleanup
            && self.cleanup_page == CleanupPage::Recycle
            && !self.recycle.loaded
        {
            self.reload_recycle_bin();
        }
        if !restored
            && let Some(space) = scan.tree.space
            && let Some(drive) = self.drives.iter_mut().find(|d| target.starts_with(&d.root))
        {
            drive.used = space.used;
            drive.total = space.total;
            drive.avail = space.avail;
        }
    }

    pub(crate) fn choose_folder(&self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("扫描此文件夹".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    app.open_scope(path, false);
                    cx.notify();
                });
            }
        })
        .detach();
    }
    pub(crate) fn open_scope(&mut self, target: PathBuf, analyze: bool) {
        self.show_drives = false;
        if analyze && self.ai_progress.is_some() {
            self.assistant.history_open = false;
            self.show_inspector = true;
            self.show_result = true;
            self.set_notice("已有分析进行中，可在右侧停止");
            return;
        }
        if self.cleanup_busy {
            self.set_notice("正在处理文件，请稍后切换");
            return;
        }
        if let Some(scan) = self.active_scan.as_mut()
            && same_scope(&scan.target, &target)
            && !scan.progress.cancel.load(Relaxed)
        {
            scan.analyze |= analyze;
            return;
        }
        if self
            .background_scan
            .as_ref()
            .is_some_and(|s| same_scope(&s.target, &target))
        {
            let mut resumed = self.background_scan.take().unwrap();
            self.park_scan();
            resumed.analyze = analyze;
            self.active_scan = Some(resumed);
            return;
        }
        let returning = self.active_scan.is_some();
        self.park_scan();
        if !self.stale_tree {
            if let Some(cached) = self.scans.take(&target) {
                self.install_tree(cached, true);
                self.set_notice(format!("已载入 {} 的扫描结果 · F5 刷新", target.display()));
                if analyze {
                    self.analyze(self.tree.as_ref().unwrap().root, false);
                }
                return;
            }
            if let Some(tree) = &self.tree
                && same_scope(&tree.root_path, &target)
            {
                let root = tree.root;
                if analyze {
                    self.analyze(root, false);
                } else if !returning {
                    self.tab = MainTab::Treemap;
                    self.navigate_to(root);
                    self.select_node(root);
                } else {
                    self.set_notice(format!("已返回 {}", target.display()));
                }
                return;
            }
        }
        self.start_scan(target);
        if let Some(scan) = self.active_scan.as_mut() {
            scan.analyze = analyze;
        }
    }
    // A scan that loses focus may finish in the background. Its channel stays
    // isolated, so a late result cannot replace the currently displayed tree.
    fn park_scan(&mut self) {
        if let Some(mut scan) = self.active_scan.take()
            && !scan.progress.cancel.load(Relaxed)
        {
            // A parked refresh must not overwrite an already browsed workspace.
            if self.scans.timestamp(&scan.target).is_some() {
                scan.progress.cancel.store(true, Relaxed);
                return;
            }
            scan.analyze = false;
            scan.plan_question = None;
            if let Some(prev) = self.background_scan.replace(scan) {
                prev.progress.cancel.store(true, Relaxed);
            }
        }
    }
    pub(crate) fn rescan(&mut self) {
        if let Some(scan) = &self.active_scan {
            self.start_scan(scan.target.clone());
        } else if let Some(tree) = &self.tree {
            self.start_scan(tree.root_path.clone());
        }
    }

    pub(crate) fn start_scan(&mut self, target: PathBuf) {
        if self.cleanup_busy {
            self.set_notice("清理完成后将自动刷新");
            return;
        }
        self.show_drives = false;
        if self
            .background_scan
            .as_ref()
            .is_some_and(|s| same_scope(&s.target, &target))
            && let Some(prev) = self.background_scan.take()
        {
            prev.progress.cancel.store(true, Relaxed);
        }
        self.cancel_dupes();
        self.context_menu = None;
        self.confirmation = None;
        if let Some(prev) = self.active_scan.take() {
            prev.progress.cancel.store(true, Relaxed);
        }
        let progress = Arc::new(ScanProgress::default());
        let p_clone = progress.clone();
        let path_clone = target.clone();
        let prefer_mft = self.prefer_mft;
        let elevated = self.elevated;
        let (tx, rx) = mpsc::channel();
        let spawn_res = std::thread::Builder::new()
            .name("spacecleaner-scan".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let res = scan_path_with_options(&path_clone, prefer_mft, p_clone.clone());
                let result = if res.cancelled || p_clone.cancel.load(Relaxed) {
                    Err("已停止扫描".into())
                } else if let Some(raw) = res.root {
                    let prepared = PreparedScan::build(
                        Arc::new(Tree::from_scan_with_hint(
                            raw,
                            path_clone,
                            (p_clone.files.load(Relaxed) + p_clone.dirs.load(Relaxed)) as usize,
                        )),
                        p_clone.read_errors(),
                        res.used_mft,
                    );
                    if p_clone.cancel.load(Relaxed) {
                        Err("已停止扫描".into())
                    } else {
                        Ok(CompletedScan::prepare(prepared, elevated))
                    }
                } else {
                    Err(res.error.unwrap_or_else(|| "未获取到扫描结果".into()))
                };
                let _ = tx.send(result);
            });
        if let Err(e) = spawn_res {
            self.set_notice(format!("启动扫描线程失败：{e}"));
            return;
        }
        self.active_scan = Some(ActiveScan {
            plan_question: None,
            analyze: false,
            started: std::time::Instant::now(),
            target: target.clone(),
            progress,
            rx,
        });
        self.set_notice(format!("正在扫描 {} ...", target.display()));
    }

    pub(crate) fn cancel_scan(&mut self) {
        if let Some(scan) = &self.active_scan {
            scan.progress.cancel.store(true, Relaxed);
            self.set_notice("正在取消扫描...");
        }
    }

    pub(crate) fn toggle_mft_mode(&mut self) {
        self.prefer_mft = !self.prefer_mft;
        let label = if self.prefer_mft {
            "已切换为 MFT 极速扫描模式（重新扫描整盘生效）"
        } else {
            "已切换为标准并行遍历模式（重新扫描生效）"
        };
        self.set_notice(label);
    }
}
