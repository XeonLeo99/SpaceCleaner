use super::super::*;

impl SpaceCleanerApp {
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

    pub(in crate::app) fn handle_root_mouse_move(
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

    pub(in crate::app) fn handle_root_mouse_up(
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
        progress.collecting.store(true, Relaxed);
        let p2 = progress.clone();
        let blocked = self
            .persisted
            .prefs
            .protected
            .iter()
            .chain(&self.persisted.prefs.ignored)
            .cloned()
            .collect::<Vec<_>>();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let files = collect_filtered(
                &tree,
                space_ai::rules::inspectable_files(&tree, root),
                min_bytes,
                &p2,
                |path| !overlaps(path, &blocked),
            );
            let groups = find_duplicates(files, p2.clone());
            let mut guards = Vec::with_capacity(groups.len());
            for group in &groups {
                if p2.cancel.load(Relaxed) {
                    return;
                }
                let mut paths: Vec<_> = group.nodes.iter().map(|&id| tree.path_of(id)).collect();
                paths.sort_unstable();
                guards.push(paths);
            }
            let _ = tx.send((groups, guards));
        });
        self.active_dupes = Some(ActiveDupes {
            started: std::time::Instant::now(),
            progress,
            rx,
            scope: root,
        });
        self.set_notice("正在比较文件内容…");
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
