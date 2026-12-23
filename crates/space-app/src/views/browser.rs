use super::*;

impl SpaceCleanerApp {
    pub(crate) fn render_drives(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let mut list = column()
            .id("parent-drives")
            .max_h(px((self.viewport.1 - 160.).max(120.)))
            .overflow_y_scroll();
        for drive in &self.drives {
            let root = drive.root.clone();
            let title = format!(
                "{}:  {}  ·  {}",
                drive.letter,
                drive.label,
                format_bytes(drive.total)
            );
            list = list.child(btn(
                format!("parent-drive-{}", drive.letter),
                title,
                t,
                cx,
                move |a, _| a.open_scope(root.clone(), false),
            ));
        }
        overlay().child(
            modal(t)
                .max_w(px(400.))
                .child(
                    row()
                        .justify_between()
                        .child(heading("本地磁盘", t))
                        .child(btn("close-drives", "返回分布图", t, cx, |a, _| {
                            a.show_drives = false
                        })),
                )
                .child(list),
        )
    }

    fn treemap_parent(&self, t: AppleTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let tree = self.tree.as_ref().unwrap();
        let (action, destination) = if self.view_root != tree.root {
            let parent = tree.nodes[self.view_root as usize].parent;
            ("返回上级", tree.path_of(parent).display().to_string())
        } else if let Some(parent) = tree.root_path.parent() {
            ("扫描上级目录", parent.display().to_string())
        } else {
            ("返回上级", "本地磁盘".to_owned())
        };
        row()
            .id("treemap-dotdot")
            .w_full()
            .flex_nowrap()
            .px(px(9.))
            .py(px(4.))
            .rounded(px(7.))
            .bg(t.card_muted)
            .cursor_pointer()
            .hover(|s| s.bg(t.accent_soft))
            .tooltip(tooltip(format!("{action} · {destination}  (Backspace)"), t))
            .on_click(cx.listener(|app, _, _, cx| {
                app.active_field = ActiveField::None;
                app.open_parent();
                cx.notify();
            }))
            .child(heading("..", t).flex_shrink_0().text_color(t.accent))
            .child(label(action, t).flex_shrink_0().text_color(t.accent))
            .child(label(destination, t).flex_1().text_ellipsis_middle())
    }

    pub(crate) fn render_main_stage(
        &self,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.tab == MainTab::Cleanup
            && (self.active_scan.is_none() || self.cleanup_page == CleanupPage::History)
        {
            return self.render_cleanup_tab(theme, cx);
        }
        if let Some(scan) = &self.active_scan {
            let files = scan.progress.files.load(Relaxed);
            let dirs = scan.progress.dirs.load(Relaxed);
            let bytes = scan.progress.bytes.load(Relaxed);
            let current = scan
                .progress
                .current_path
                .lock()
                .map(|s| s.clone())
                .unwrap_or_default();
            return div()
                .flex_1()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.window_bg)
                .child(
                    div()
                        .w_full()
                        .max_w(px(460.0))
                        .min_w_0()
                        .overflow_hidden()
                        .p(px(24.0))
                        .rounded(px(16.0))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.border_strong)
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_base()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text)
                                .truncate()
                                .text_ellipsis_middle()
                                .child(format!("正在扫描 {}", scan.target.display())),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.text_secondary)
                                .child(format!(
                                    "已发现 {} 个文件 · {} 个目录 · {}",
                                    format_count(files),
                                    format_count(dirs),
                                    format_bytes(bytes)
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.text_tertiary)
                                .overflow_hidden()
                                .child(current),
                        )
                        .child(label(
                            format!(
                                "耗时 {:.1}s{}",
                                scan.started.elapsed().as_secs_f32(),
                                if scan.analyze {
                                    " · 完成后将自动诊断"
                                } else {
                                    ""
                                }
                            ),
                            theme,
                        ))
                        .child(
                            div()
                                .id("cancel-scan")
                                .w(px(92.0))
                                .py(px(6.0))
                                .rounded(px(8.0))
                                .bg(theme.danger_soft)
                                .flex()
                                .justify_center()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.danger)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_scan();
                                    cx.notify();
                                }))
                                .child("停止扫描"),
                        ),
                )
                .into_any_element();
        }

        let (Some(tree), Some(vals)) = (&self.tree, &self.vals) else {
            return div()
                .flex_1()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.text_secondary)
                .child(
                    card(theme)
                        .child(heading("空间去哪了？", theme))
                        .child(note("选择左侧磁盘，或扫描一个文件夹。", theme))
                        .child(primary(
                            btn("start-folder", "选择文件夹…", theme, cx, |a, cx| {
                                a.choose_folder(cx)
                            }),
                            theme,
                        )),
                )
                .into_any_element();
        };

        match self.tab {
            MainTab::Treemap => {
                let canvas_el = treemap_canvas(TreemapRenderProps {
                    tree: tree.clone(),
                    vals: vals.clone(),
                    view_root: self.view_root,
                    max_depth: self.detail.max_depth(),
                    min_box: self.detail.min_box(),
                    vals_ver: self.vals_ver,
                    expanded: self.expanded.clone(),
                    expanded_ver: self.expanded_ver,
                    hovered: self.hovered_node,
                    selected: self.selected_node,
                    theme,
                    state: self.treemap_state.clone(),
                });

                div()
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .p(px(10.0))
                    .bg(theme.window_bg)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(self.treemap_parent(theme, cx))
                    .child(
                        div()
                            .id("treemap-container")
                            .flex_1()
                            .min_h_0()
                            .size_full()
                            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                                this.handle_canvas_move(ev, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                    this.handle_canvas_click(ev, cx);
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                    this.handle_canvas_click(ev, cx);
                                }),
                            )
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                                this.handle_canvas_scroll(ev, cx);
                            }))
                            .child(canvas_el),
                    )
                    .into_any_element()
            }
            MainTab::Ranking => self.ranking(theme, cx),
            MainTab::Changes => self.changes_view(theme, cx),
            MainTab::Dupes => self.duplicates(theme, cx),
            MainTab::Cleanup => self.render_cleanup_tab(theme, cx),
        }
    }

    fn file_row(
        &self,
        id: u32,
        subtitle: String,
        tag: String,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let tree = self.tree.as_ref().unwrap();
        let node = &tree.nodes[id as usize];
        let path = tree.path_of(id);
        let selected = self.selected_node == Some(id);
        let dir = node.is_dir();
        card(t)
            .id(SharedString::from(format!("file-{id}")))
            .cursor_pointer()
            .hover(|s| s.bg(t.card_muted))
            .border_color(if selected { t.accent } else { t.border })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |a, e: &MouseDownEvent, _, cx| {
                    a.select_node(id);
                    if e.click_count == 2 {
                        if dir {
                            a.locate_node(id)
                        } else {
                            a.ctx_open_folder(id)
                        }
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |a, e: &MouseDownEvent, _, cx| {
                    a.open_context_menu(id, e.position.x.into(), e.position.y.into());
                    cx.notify();
                }),
            )
            .child(
                row()
                    .flex_nowrap()
                    .child(heading(node.name.to_string(), t).flex_1().truncate())
                    .child(label(tag, t).flex_shrink_0().text_color(t.accent)),
            )
            .child(label(subtitle, t).text_ellipsis_middle())
            .when(selected, |el| {
                el.child(
                    row()
                        .child(btn(
                            format!("map-{id}"),
                            "分布图定位",
                            t,
                            cx,
                            move |a, _| a.locate_node(id),
                        ))
                        .child(btn(format!("ask-{id}"), "问 AI", t, cx, move |a, _| {
                            a.analyze(id, true)
                        }))
                        .child(self.queue_button(id, &path, t, cx)),
                )
            })
    }
    fn ranking(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let tree = self.tree.as_ref().unwrap();
        let vals = self.vals.as_ref().unwrap();
        let ranking = self.ranked_files();
        let count = ranking.count;
        let mut pane = scroll("ranking").child(
            row()
                .justify_between()
                .child(heading(
                    format!("当前目录 · {} 个文件", format_count(count as u64)),
                    t,
                ))
                .child(btn(
                    "sort",
                    if self.rank_desc {
                        "大小 ↓"
                    } else {
                        "大小 ↑"
                    },
                    t,
                    cx,
                    |a, _| a.rank_desc = !a.rank_desc,
                )),
        );
        for &(id, size) in &ranking.rows {
            pane = pane.child(self.file_row(
                id,
                tree.path_of(id).display().to_string(),
                format!(
                    "{} · {:.1}%",
                    format_bytes(size),
                    100. * size as f64 / vals.size[self.view_root as usize].max(1) as f64
                ),
                t,
                cx,
            ));
        }
        pane.when(count > self.rank_limit, |el| {
            el.child(btn("more-files", "显示更多", t, cx, |a, _| {
                a.rank_limit += 50
            }))
        })
        .into_any_element()
    }
    fn changes_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let mut pane = scroll("changes").child(heading("与上次完整扫描相比 · 按目录增长量排序", t));
        if self.prev_snapshot_time.is_some() {
            // Only top-level folders: summing parent and child deltas double counts growth.
            let (mut gain, mut loss) = (0u64, 0u64);
            for change in self.changes.iter().filter(|ch| !ch.rel_path.contains('/')) {
                if change.delta_bytes > 0 {
                    gain += change.delta_bytes as u64;
                } else {
                    loss += change.delta_bytes.unsigned_abs();
                }
            }
            pane = pane.child(note(
                format!(
                    "一级目录 · 新增 {} · 减少 {} · 净变化 {}{}",
                    format_bytes(gain),
                    format_bytes(loss),
                    if gain >= loss { "+" } else { "−" },
                    format_bytes(gain.abs_diff(loss))
                ),
                t,
            ));
        }
        if self.changes.is_empty() {
            pane = pane.child(note(
                if self.prev_snapshot_time.is_none() {
                    "需要两次完整扫描才能比较。按 F5 刷新。"
                } else {
                    "暂无明显变化"
                },
                t,
            ));
        }
        for ch in self.changes.iter().take(self.changes_limit) {
            let delta = format!(
                "{}{}",
                if ch.delta_bytes > 0 { "+" } else { "−" },
                format_bytes(ch.delta_bytes.unsigned_abs())
            );
            if let Some(id) = ch.node_id {
                pane = pane.child(self.file_row(
                    id,
                    format!(
                        "{} · {} → {}",
                        ch.rel_path,
                        format_bytes(ch.before_bytes),
                        format_bytes(ch.now_bytes)
                    ),
                    delta,
                    t,
                    cx,
                ));
            } else {
                pane = pane.child(note(format!("已移除 · {} · {delta}", ch.rel_path), t));
            }
        }
        pane.when(self.changes.len() > self.changes_limit, |el| {
            el.child(btn("more-changes", "显示更多", t, cx, |a, _| {
                a.changes_limit += 40
            }))
        })
        .into_any_element()
    }
    fn duplicates(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let tree = self.tree.as_ref().unwrap();
        let mut pane = scroll("duplicates")
            .child(heading("重复文件 · 逐个选择，至少保留一份", t))
            .child(
                label(
                    format!("查找范围：{}", tree.path_of(self.view_root).display()),
                    t,
                )
                .text_ellipsis_middle(),
            );
        if let Some(task) = &self.active_dupes {
            let p = &task.progress;
            pane = pane.child(
                row()
                    .child(note(
                        format!(
                            "正在比较 {}/{}",
                            p.files_done.load(Relaxed),
                            p.files_total.load(Relaxed)
                        ),
                        t,
                    ))
                    .child(btn("cancel-dupes", "停止查重", t, cx, |a, _| {
                        a.cancel_dupes()
                    })),
            );
        } else {
            let mut bar = row();
            for (i, (_, title)) in DUP_MIN_PRESETS.iter().enumerate() {
                bar = bar.child(
                    btn(format!("min-{i}"), *title, t, cx, move |a, _| {
                        a.dup_min_idx = i
                    })
                    .when(self.dup_min_idx == i, |el| primary(el, t)),
                );
            }
            pane = pane.child(bar.child(btn("start-dupes", "开始查重", t, cx, |a, _| {
                a.start_dupes_scan()
            })));
        }
        if let Some(scope) = self.dup_scope {
            pane = pane.child(
                label(
                    format!(
                        "结果：{} · {} 组 · 最多可节省 {}",
                        tree.path_of(scope).display(),
                        self.dup_groups.len(),
                        format_bytes(self.dup_groups.iter().map(|g| g.wasted_bytes()).sum())
                    ),
                    t,
                )
                .text_ellipsis_middle(),
            );
        }
        for (i, g) in self.dup_groups.iter().enumerate().take(self.dup_limit) {
            let expanded = self.expanded_dupes.contains(&i);
            pane = pane.child(btn(
                format!("group-{i}"),
                format!(
                    "{} {} 份 · 单份 {} · 可节省 {}",
                    if expanded { "▾" } else { "▸" },
                    g.nodes.len(),
                    format_bytes(g.size),
                    format_bytes(g.wasted_bytes())
                ),
                t,
                cx,
                move |a, _| {
                    if !a.expanded_dupes.remove(&i) {
                        a.expanded_dupes.insert(i);
                    }
                },
            ));
            if expanded {
                for &id in &g.nodes {
                    let path = tree.path_of(id);
                    pane = pane.child(self.file_row(
                        id,
                        path.display().to_string(),
                        format_bytes(g.size),
                        t,
                        cx,
                    ));
                }
            }
        }
        pane.when(self.dup_groups.len() > self.dup_limit, |el| {
            el.child(btn("more-dupes", "显示更多", t, cx, |a, _| {
                a.dup_limit += 25
            }))
        })
        .into_any_element()
    }
    pub(super) fn queue_button(
        &self,
        id: u32,
        path: &std::path::Path,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = self
            .cleanup_items
            .iter()
            .any(|i| i.selected && std::path::Path::new(&i.path) == path);
        btn(
            format!("queue-{id}"),
            if selected {
                "✓ 移出待清理"
            } else {
                "加入待清理"
            },
            t,
            cx,
            move |a, _| a.queue_node(id),
        )
        .text_color(t.accent)
    }
    pub(crate) fn render_context_menu(
        &self,
        menu: ContextMenuState,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = menu.node_id;
        let tree = self.tree.as_ref().unwrap();
        let n = &tree.nodes[id as usize];
        let path = tree.path_of(id);
        let mut popup = card(t)
            .absolute()
            .w(px(220.))
            .left(px(menu.x.min(self.viewport.0 - 228.)))
            .top(px(menu.y.min(self.viewport.1 - 348.)))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|a, _, _, cx| {
                a.close_context_menu();
                cx.notify();
            }))
            .child(heading(n.name.to_string(), t).truncate());
        if n.is_dir() {
            popup = popup
                .child(btn("enter-dir", "进入目录", t, cx, move |a, _| {
                    a.locate_node(id)
                }))
                .child(btn(
                    "expand",
                    "展开 / 收起子项",
                    t,
                    cx,
                    move |a, _| {
                        a.close_context_menu();
                        a.toggle_expand(id);
                    },
                ));
        } else {
            popup = popup.child(btn("open-file", "打开文件", t, cx, move |a, _| {
                a.ctx_open_file(id)
            }));
        }
        popup = popup
            .child(btn(
                "open-dir",
                "资源管理器定位",
                t,
                cx,
                move |a, _| a.ctx_open_folder(id),
            ))
            .child(btn("props", "属性", t, cx, move |a, _| {
                a.ctx_show_properties(id)
            }))
            .child(btn("copy-path", "复制路径", t, cx, move |a, cx| {
                a.ctx_copy_path(id, cx)
            }))
            .child(btn(
                "ctx-ai",
                "问 AI 能不能清理",
                t,
                cx,
                move |a, _| a.analyze(id, true),
            ));
        if let Some(reason) = check_hard_redline(&path) {
            popup.child(note(reason, t).text_color(t.danger))
        } else if id != tree.root && (!n.is_dir() || classify_path(&path).is_some()) {
            popup.child(self.queue_button(id, &path, t, cx))
        } else {
            popup
        }
    }
}
