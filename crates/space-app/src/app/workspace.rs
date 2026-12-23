use super::*;

pub(crate) struct PreparedScan {
    tree: Arc<Tree>,
    full: Arc<Values>,
    visible: Arc<Values>,
    report: space_ai::rules::QuickScanReport,
    errors: u64,
    mft: bool,
}

impl PreparedScan {
    fn build(tree: Arc<Tree>, errors: u64, mft: bool) -> Self {
        let full =
            Arc::new(tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false));
        let visible = if tree.is_drive_root {
            Arc::new(tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, true))
        } else {
            full.clone()
        };
        let report = quick_scan_tree(&tree, &full, 10 * 1024 * 1024);
        Self {
            tree,
            full,
            visible,
            report,
            errors,
            mft,
        }
    }
}

pub(crate) struct Ranking {
    key: (u64, u32, usize, bool),
    pub(crate) count: usize,
    pub(crate) rows: Vec<(u32, u64)>,
}

impl SpaceCleanerApp {
    pub(super) fn poll_background_tasks(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = self.cleanup_busy;
        if self
            .toast_until
            .is_some_and(|until| std::time::Instant::now() >= until)
        {
            self.toast_until = None;
            changed = true;
        }

        if let Some(scan) = &self.active_scan {
            match scan.rx.try_recv() {
                Ok(result) => {
                    let elapsed = scan.started.elapsed().as_secs_f32();
                    let target = scan.target.clone();
                    let analyze = scan.analyze;
                    let cancelled = scan.progress.cancel.load(Relaxed);
                    self.active_scan = None;
                    if cancelled {
                        self.set_notice("已停止扫描，已丢弃未完成的结果");
                    } else if let Err(err) = result {
                        self.set_notice(err);
                    } else if let Ok(prepared) = result {
                        self.install_tree(prepared, false);
                        let mode_tag = if self.last_used_mft {
                            "NTFS MFT"
                        } else {
                            "并行遍历"
                        };
                        self.status_notice = Some(format!(
                            "{} · {} 个文件 · {mode_tag} · {elapsed:.2}s · {} 处读取失败",
                            target.display(),
                            space_core::model::format_count(
                                self.full_values.as_ref().unwrap().files[self.view_root as usize]
                            ),
                            self.scan_errors
                        ));
                        self.toast_until = None;
                        if analyze {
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
                Ok(groups) => {
                    if let Some(tree) = &self.tree {
                        for g in &groups {
                            let mut paths: Vec<_> =
                                g.nodes.iter().map(|&id| tree.path_of(id)).collect();
                            paths.sort();
                            self.duplicate_guards.insert(paths);
                        }
                    }
                    self.dup_scope = Some(dupes.scope);
                    self.dup_limit = 25;
                    let unreadable = dupes.progress.unreadable.load(Relaxed);
                    self.expanded_dupes.clear();
                    self.active_dupes = None;
                    let total_wasted: u64 = groups.iter().map(|g| g.wasted_bytes()).sum();
                    self.set_notice(format!(
                        "查重完成：{} 组，最多可节省 {} · 跳过 {unreadable} 项",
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

    fn install_tree(&mut self, prepared: PreparedScan, cached: bool) {
        let PreparedScan {
            tree,
            full,
            visible,
            report,
            errors,
            mft,
        } = prepared;
        self.detach_analysis();
        self.assistant.generation += 1;
        self.explorer = explorer::Explorer {
            split_height: self.explorer.split_height,
            mode: self.explorer.mode,
            paint: self.explorer.paint,
            logical: self.explorer.logical,
            ..Default::default()
        };
        self.show_drives = false;
        self.cancel_dupes();
        self.context_menu = None;
        self.confirmation = None;
        let target = tree.root_path.clone();
        let same = self.tree.as_ref().is_some_and(|t| t.root_path == target);
        let old_view = if same {
            self.tree.as_ref().map(|t| t.path_of(self.view_root))
        } else {
            None
        };
        if !same {
            if self.active_field == ActiveField::Filter {
                self.active_field = ActiveField::None;
            }
            if let Some(old) = &self.tree {
                let picked: Vec<_> = self
                    .cleanup_items
                    .drain(..)
                    .filter(|i| i.selected)
                    .collect();
                if !picked.is_empty() {
                    self.parked.insert(old.root_path.clone(), picked);
                }
            }
            self.cached_tree = self
                .tree
                .take()
                .filter(|t| !self.stale_tree && t.nodes.len() <= 350_000)
                .map(|tree| {
                    let full = self.full_values.take().unwrap();
                    let report = quick_scan_tree(&tree, &full, 10 * 1024 * 1024);
                    let visible = if self.applied_query.is_empty()
                        && self.filter_idx.is_none()
                        && !self.explorer.logical
                    {
                        self.vals.take().unwrap()
                    } else {
                        Arc::new(tree.compute_values(
                            SizeMode::OnDisk,
                            &Filter::default(),
                            false,
                            true,
                        ))
                    };
                    PreparedScan {
                        tree,
                        full,
                        visible,
                        report,
                        errors: self.scan_errors,
                        mft: self.last_used_mft,
                    }
                });
            self.cleanup_items = self.parked.remove(&target).unwrap_or_default();
            self.tab = MainTab::Treemap;
            self.filter_input.clear();
            self.applied_query.clear();
            self.filter_idx = None;
            self.cleanup_page = CleanupPage::Suggestions;
        }
        self.stale_tree = false;
        self.view_root = old_view
            .and_then(|p| tree.find_node_by_path(&p))
            .filter(|&id| tree.nodes[id as usize].is_dir())
            .unwrap_or(tree.root);
        self.selected_node = Some(self.view_root);
        self.hovered_node = None;
        self.last_click = None;
        self.history_back.clear();
        self.history_forward.clear();
        self.changes_limit = 40;
        self.expanded = Default::default();
        self.expanded_ver += 1;
        self.dup_scope = None;
        self.dup_groups.clear();
        self.expanded_dupes.clear();
        self.changes.clear();
        self.prev_snapshot_time = None;
        self.scan_errors = errors;
        self.last_used_mft = mft;
        self.full_values = Some(full);
        self.vals = Some(visible);
        self.vals_ver += 1;
        self.tree = Some(tree);
        if self.explorer.logical || self.filter_idx.is_some() || !self.applied_query.is_empty() {
            self.recompute_values();
        }
        self.install_candidates(report);
        if !cached && self.scan_errors == 0 {
            self.update_history_snapshots(&target);
        }
        self.explorer.growth = Arc::new(
            self.changes
                .iter()
                .filter_map(|c| c.node_id.map(|id| (id, c.delta_bytes)))
                .collect(),
        );
        self.persisted.recent_paths.retain(|p| *p != target);
        self.persisted.recent_paths.insert(0, target);
        self.persisted.recent_paths.truncate(5);
        let _ = save_config(&self.persisted);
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
        if self.active_scan.is_none() && !self.stale_tree {
            if self
                .cached_tree
                .as_ref()
                .is_some_and(|t| t.tree.root_path == target && !self.parked.contains_key(&target))
            {
                let cached = self.cached_tree.take().unwrap();
                self.install_tree(cached, true);
                self.set_notice("已载入上次扫描结果 · F5 刷新");
            }
            if let Some(tree) = &self.tree
                && tree.root_path == target
            {
                let root = tree.root;
                if analyze {
                    self.analyze(root, false);
                } else {
                    self.navigate_to(root);
                    self.tab = MainTab::Treemap;
                    self.select_node(root);
                }
                return;
            }
        }
        self.start_scan(target);
        if let Some(scan) = self.active_scan.as_mut() {
            scan.analyze = analyze;
        }
    }
    pub(crate) fn rescan(&mut self) {
        if let Some(tree) = &self.tree {
            self.start_scan(tree.root_path.clone());
        }
    }
    fn update_history_snapshots(&mut self, target: &std::path::Path) {
        let Some(tree) = &self.tree else { return };
        let Some(unfiltered) = self.full_values.as_deref() else {
            return;
        };
        let prev_list = list_snapshots(target);
        if let Some(prev_entry) = prev_list.first() {
            if let Ok(prev_snap) = load_snapshot(&prev_entry.file) {
                self.changes = compute_changes(tree, unfiltered, &prev_snap);
                self.prev_snapshot_time = Some(prev_snap.time);
            }
        } else {
            self.changes.clear();
            self.prev_snapshot_time = None;
        }
        let now_snap = capture_snapshot(tree, unfiltered, now_unix_secs(), self.elevated);
        let _ = save_snapshot(target, &now_snap);
    }

    pub(crate) fn start_scan(&mut self, target: PathBuf) {
        if self.cleanup_busy {
            self.set_notice("清理完成后将自动刷新");
            return;
        }
        self.show_drives = false;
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
        let (tx, rx) = mpsc::channel();
        let spawn_res = std::thread::Builder::new()
            .name("spacecleaner-scan".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let res = scan_path_with_options(&path_clone, prefer_mft, p_clone.clone());
                let result = if res.cancelled || p_clone.cancel.load(Relaxed) {
                    Err("已停止扫描".into())
                } else if let Some(raw) = res.root {
                    Ok(PreparedScan::build(
                        Arc::new(Tree::from_scan(raw, path_clone)),
                        p_clone.errors.load(Relaxed),
                        res.used_mft,
                    ))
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

    pub(crate) fn open_context_menu(&mut self, node_id: u32, pos_x: f32, pos_y: f32) {
        let Some(tree) = &self.tree else { return };
        if (node_id as usize) >= tree.nodes.len() || tree.nodes[node_id as usize].is_pseudo() {
            return;
        }
        self.select_node(node_id);
        self.context_menu = Some(ContextMenuState {
            node_id,
            x: pos_x.max(8.0),
            y: pos_y.max(8.0),
        });
    }

    pub(crate) fn close_context_menu(&mut self) {
        self.context_menu = None;
    }

    pub(crate) fn ctx_open_folder(&mut self, node_id: u32) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id);
            let _ = open_in_explorer(&p);
        }
    }

    pub(crate) fn ctx_open_file(&mut self, node_id: u32) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id);
            if let Err(e) = open_file_default(&p) {
                self.set_notice(format!("打开文件失败：{e}"));
            }
        }
    }

    pub(crate) fn ctx_show_properties(&mut self, node_id: u32) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id);
            if let Err(e) = show_file_properties(&p) {
                self.set_notice(format!("打开属性窗口失败：{e}"));
            }
        }
    }

    pub(crate) fn ctx_copy_path(&mut self, node_id: u32, cx: &mut Context<Self>) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id).to_string_lossy().into_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(p.clone()));
            self.set_notice(format!("已复制路径：{p}"));
        }
    }

    pub(crate) fn start_splitter_drag(&mut self, kind: SplitterKind, ev: &MouseDownEvent) {
        if ev.click_count == 2 {
            self.persisted.panel_widths = None;
            self.save_preferences();
            return;
        }
        let start_width = match kind {
            SplitterKind::Left => self.sidebar_width,
            SplitterKind::Right => self.inspector_width,
        };
        self.context_menu = None;
        self.hovered_node = None;
        self.splitter_drag = Some(SplitterDrag {
            kind,
            start_x: f32::from(ev.position.x),
            start_width,
        });
    }

    pub(super) fn handle_root_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((y, start)) = self.explorer.split_drag {
            self.explorer.split_height = Some(
                (start + y - f32::from(ev.position.y))
                    .clamp(70., (self.viewport.1 - 240.).max(70.)),
            );
            cx.notify();
        } else if let Some(drag) = self.splitter_drag {
            let dx = f32::from(ev.position.x) - drag.start_x;
            match drag.kind {
                SplitterKind::Left => {
                    self.sidebar_width = (drag.start_width + dx).clamp(160.0, 420.0);
                }
                SplitterKind::Right => {
                    self.inspector_width = (drag.start_width - dx).clamp(250.0, 560.0);
                }
            }
            cx.notify();
        }
    }

    pub(super) fn handle_root_mouse_up(
        &mut self,
        _ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.explorer.split_drag = None;
        if self.splitter_drag.take().is_some() {
            self.persisted.panel_widths = Some((self.sidebar_width, self.inspector_width));
            let _ = save_config(&self.persisted);
            cx.notify();
        }
    }

    pub(crate) fn trigger_uac_relaunch(&mut self) {
        if self.elev_busy || self.elevated {
            return;
        }
        let cwd = std::env::current_dir().ok();
        let tx = self.async_tx.clone();
        self.elev_busy = true;
        self.set_notice("正在后台请求 UAC 管理员授权（请留意系统弹窗）...");
        std::thread::spawn(move || {
            let res = relaunch_as_admin(cwd.as_deref()).map_err(|e| e.to_string());
            let _ = tx.send(AsyncAiMsg::ElevationDone(res));
        });
    }

    pub(crate) fn cancel_dupes(&mut self) {
        if let Some(prev) = self.active_dupes.take() {
            prev.progress.cancel.store(true, Relaxed);
            self.set_notice("已停止查重");
        }
    }
    pub(crate) fn start_dupes_scan(&mut self) {
        if self.active_scan.is_some() || self.cleanup_busy || self.stale_tree {
            return;
        }
        let Some(tree) = &self.tree else { return };
        if let Some(prev) = self.active_dupes.take() {
            prev.progress.cancel.store(true, Relaxed);
        }
        let min_bytes = DUP_MIN_PRESETS[self.dup_min_idx].0;
        let tree = tree.clone();
        let root = self.view_root;
        let progress = Arc::new(DupProgress::default());
        let p2 = progress.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let groups = find_duplicates(collect_candidates(&tree, root, min_bytes), p2);
            let _ = tx.send(groups);
        });
        self.active_dupes = Some(ActiveDupes {
            progress,
            rx,
            scope: root,
        });
        self.set_notice("正在比较文件内容…");
    }

    pub(crate) fn apply_filter(&mut self, preset: Option<usize>) {
        if preset.is_some() {
            self.filter_input.clear();
        }
        if let Some(e) = Filter::parse(&self.filter_input, now_unix_secs()).error {
            self.set_notice(e);
            return;
        }
        self.filter_idx = preset;
        self.applied_query = self.filter_input.clone();
        self.recompute_values();
    }
    pub(crate) fn recompute_values(&mut self) {
        let active_query = if !self.applied_query.trim().is_empty() {
            self.applied_query.as_str()
        } else if let Some(i) = self.filter_idx {
            PRESET_FILTERS[i].query
        } else {
            ""
        };
        let filter = if active_query.is_empty() {
            Filter::default()
        } else {
            Filter::parse(active_query, now_unix_secs())
        };
        let Some(tree) = &self.tree else { return };
        // Free space is shown on the drive card, never as a weighted map tile.
        let mode = if self.explorer.logical {
            SizeMode::Apparent
        } else {
            SizeMode::OnDisk
        };
        let vals = Arc::new(tree.compute_values(mode, &filter, false, !self.explorer.logical));
        self.explorer.group = None;
        self.explorer.multi.clear();
        self.rank_limit = 50;
        self.vals = Some(vals);
        self.vals_ver = self.vals_ver.wrapping_add(1);
    }
    pub(crate) fn ranked_files(&self) -> std::cell::Ref<'_, Ranking> {
        let key = (
            self.vals_ver,
            self.view_root,
            self.rank_limit,
            self.rank_desc,
        );
        if self
            .ranking_cache
            .borrow()
            .as_ref()
            .is_none_or(|r| r.key != key)
        {
            let tree = self.tree.as_ref().unwrap();
            let vals = self.vals.as_ref().unwrap();
            let mut rows = Vec::new();
            let mut stack = vec![self.view_root];
            while let Some(id) = stack.pop() {
                let node = &tree.nodes[id as usize];
                let bytes = vals.size[id as usize];
                if bytes == 0 || node.is_pseudo() {
                    continue;
                }
                if node.is_dir() {
                    stack.extend_from_slice(&node.children);
                } else {
                    rows.push((id, bytes));
                }
            }
            let count = rows.len();
            let sort_key =
                |(id, n): &(u32, u64)| (if self.rank_desc { u64::MAX - *n } else { *n }, *id);
            if count > self.rank_limit {
                rows.select_nth_unstable_by_key(self.rank_limit, sort_key);
                rows.truncate(self.rank_limit);
            }
            rows.sort_unstable_by_key(sort_key);
            rows.shrink_to_fit();
            self.ranking_cache
                .replace(Some(Ranking { key, count, rows }));
        }
        std::cell::Ref::map(self.ranking_cache.borrow(), |r| r.as_ref().unwrap())
    }
    pub(crate) fn select_node(&mut self, id: u32) {
        self.explorer.multi.clear();
        self.explorer.anchor = Some(id);
        self.selected_node = Some(id);
        self.context_menu = None;
    }
    pub(crate) fn locate_node(&mut self, id: u32) {
        if let Some(tree) = &self.tree {
            let n = &tree.nodes[id as usize];
            let dir = if n.is_dir() { id } else { n.parent };
            self.tab = MainTab::Treemap;
            self.navigate_to(dir);
            self.select_node(id);
        }
    }

    pub(crate) fn navigate_to(&mut self, target: u32) {
        let Some(tree) = &self.tree else { return };
        if !tree.nodes[target as usize].is_dir() || target == self.view_root {
            return;
        }
        self.history_back.push(self.view_root);
        self.history_forward.clear();
        self.enter_directory(target);
    }

    fn enter_directory(&mut self, target: u32) {
        self.view_root = target;
        self.select_node(target);
        self.last_click = None;
        self.hovered_node = None;
        self.expanded = Arc::new(HashSet::new());
        self.expanded_ver += 1;
        self.explorer.group = None;
        self.explorer.collapsed = Default::default();
    }

    pub(crate) fn navigate_up(&mut self) {
        let Some(tree) = &self.tree else { return };
        let parent = tree.nodes[self.view_root as usize].parent;
        if parent != space_core::model::NONE {
            self.navigate_to(parent);
        }
    }

    pub(crate) fn open_parent(&mut self) {
        let Some(tree) = &self.tree else { return };
        if self.active_scan.is_some() || self.tab == MainTab::Cleanup {
            return;
        }
        if self.view_root != tree.root {
            self.navigate_up();
        } else if let Some(parent) = tree.root_path.parent() {
            self.open_scope(parent.to_owned(), false);
        } else {
            self.show_drives = true;
        }
    }

    pub(crate) fn navigate_back(&mut self) {
        if let Some(prev) = self.history_back.pop() {
            self.history_forward.push(self.view_root);
            self.enter_directory(prev);
        }
    }
    pub(crate) fn navigate_forward(&mut self) {
        if let Some(id) = self.history_forward.pop() {
            self.history_back.push(self.view_root);
            self.enter_directory(id);
        }
    }

    pub(crate) fn handle_canvas_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let st = self.treemap_state.borrow();
        let lx: f32 = f32::from(ev.position.x) - st.origin_x;
        let ly: f32 = f32::from(ev.position.y) - st.origin_y;
        let hit = hit_test(&st.items, lx, ly).map(|it| it.node);
        if hit != self.hovered_node {
            self.hovered_node = hit;
            cx.notify();
        }
    }

    pub(crate) fn handle_canvas_click(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        self.active_field = ActiveField::None;
        let hit_item = {
            let st = self.treemap_state.borrow();
            let lx: f32 = f32::from(ev.position.x) - st.origin_x;
            let ly: f32 = f32::from(ev.position.y) - st.origin_y;
            hit_test(&st.items, lx, ly).copied()
        };
        let Some(item) = hit_item else { return };
        if item.kind == space_core::layout::ItemKind::Group {
            self.explorer.mode = explorer::Mode::Mixed;
            self.explorer.group = Some((item.node, item.count as usize));
            self.explorer.multi.clear();
            self.last_click = None;
            cx.notify();
            return;
        }

        if ev.button == MouseButton::Right {
            self.open_context_menu(
                item.node,
                f32::from(ev.position.x),
                f32::from(ev.position.y),
            );
            cx.notify();
            return;
        }

        if ev.button != MouseButton::Left {
            return;
        }
        self.context_menu = None;

        let now = std::time::Instant::now();
        let is_double = self
            .last_click
            .map(|(n, t)| n == item.node && now.duration_since(t) < Duration::from_millis(360))
            .unwrap_or(false);
        self.last_click = Some((item.node, now));
        self.pick(item.node, ev.modifiers.control, ev.modifiers.shift);

        if is_double && !ev.modifiers.control && !ev.modifiers.shift {
            self.last_click = None;
            if let Some(tree) = &self.tree {
                let node = &tree.nodes[item.node as usize];
                if node.is_dir() {
                    self.navigate_to(item.node);
                } else if !node.is_pseudo() {
                    self.ctx_open_folder(item.node);
                }
            }
        }
        cx.notify();
    }
    pub(crate) fn toggle_expand(&mut self, id: u32) {
        let is_open = self
            .treemap_state
            .borrow()
            .items
            .iter()
            .any(|it| it.node == id && it.kind == space_core::layout::ItemKind::DirOpen);
        if is_open {
            Arc::make_mut(&mut self.expanded).remove(&id);
            Arc::make_mut(&mut self.explorer.collapsed).insert(id);
        } else {
            Arc::make_mut(&mut self.explorer.collapsed).remove(&id);
            Arc::make_mut(&mut self.expanded).insert(id);
        }
        self.expanded_ver += 1;
    }

    pub(crate) fn handle_canvas_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        if !ev.modifiers.control {
            return;
        }
        let delta_y: f32 = match ev.delta {
            gpui::ScrollDelta::Lines(p) => p.y,
            gpui::ScrollDelta::Pixels(p) => f32::from(p.y) / 20.0,
        };
        if delta_y < -0.2 {
            self.navigate_up();
            cx.notify();
        } else if delta_y > 0.2 {
            if let Some(hovered) = self.hovered_node {
                self.navigate_to(hovered);
                cx.notify();
            }
        }
    }
}
