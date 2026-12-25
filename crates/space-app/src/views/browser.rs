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
            .px(px(6.))
            .py(px(2.))
            .rounded(px(6.))
            .bg(gpui::rgba(0))
            .cursor_pointer()
            .hover(move |s| s.bg(t.text.opacity(0.045)))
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
            && (self.active_scan.is_none()
                || matches!(
                    self.cleanup_page,
                    CleanupPage::History | CleanupPage::Recycle
                ))
        {
            return self.render_cleanup_tab(theme, cx);
        }
        if let Some(scan) = &self.active_scan {
            let files = scan.progress.files.load(Relaxed);
            let dirs = scan.progress.dirs.load(Relaxed);
            let bytes = scan.progress.bytes.load(Relaxed);
            let errors = scan.progress.read_errors();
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
                        .when(errors.total > 0, |el| {
                            el.child(note(errors.to_string(), theme).text_color(theme.warning))
                        })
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
            let mut home = scroll("overview")
                .p(px(18.))
                .child(heading("磁盘概览", theme).text_lg())
                .child(note(
                    "扫描后查看增长趋势，或直接告诉助手：帮我腾出 10 GB，保留开发环境。",
                    theme,
                ));
            if !self.interrupted.is_empty() {
                home = home.child(
                    btn(
                        "interrupted",
                        "上次操作中断 · 查看待核对项目",
                        theme,
                        cx,
                        |a, _| a.center(CleanupPage::History),
                    )
                    .text_color(theme.warning),
                );
            }
            for d in &self.drives {
                let scan = d.root.clone();
                let diag = scan.clone();
                let ratio = d.used as f32 / d.total.max(1) as f32;
                home = home.child(
                    card(theme)
                        .child(
                            row()
                                .justify_between()
                                .child(heading(format!("{}:  {}", d.letter, d.label), theme))
                                .child(label(
                                    format!(
                                        "可用 {} / {}",
                                        format_bytes(d.avail),
                                        format_bytes(d.total)
                                    ),
                                    theme,
                                )),
                        )
                        .child(meter(
                            ratio,
                            if ratio > 0.85 {
                                theme.warning
                            } else {
                                theme.accent
                            },
                            theme,
                        ))
                        .child(self.drive_trend(d.letter, d.used, theme))
                        .child(self.alert_view(d.letter, d.avail, theme, cx))
                        .child(
                            row()
                                .child(btn(
                                    format!("local-{}", d.letter),
                                    "本地扫描",
                                    theme,
                                    cx,
                                    move |a, _| a.open_scope(scan.clone(), false),
                                ))
                                .child(primary(
                                    btn(
                                        format!("ai-{}", d.letter),
                                        "✦ 扫描并诊断",
                                        theme,
                                        cx,
                                        move |a, _| a.open_scope(diag.clone(), true),
                                    ),
                                    theme,
                                )),
                        ),
                );
            }
            home = home.child(btn(
                "start-folder",
                "选择文件夹…",
                theme,
                cx,
                |a, cx| a.choose_folder(cx),
            ));
            if self.impact.last.is_some() {
                home = home.child(self.impact_summary(theme));
                home = home.child(btn(
                    "last-clean",
                    "查看清理记录与分盘统计 →",
                    theme,
                    cx,
                    |a, _| a.center(CleanupPage::History),
                ));
            }
            return home.into_any_element();
        };

        if self.view_jobs.filtering() && matches!(self.tab, MainTab::Treemap | MainTab::Ranking) {
            return column()
                .p(px(12.))
                .child(note("正在更新筛选结果…", theme))
                .into_any_element();
        }
        match self.tab {
            MainTab::Treemap => {
                use crate::app::explorer::Mode;
                let canvas_el = treemap_canvas(TreemapRenderProps {
                    paint: self.explorer.paint,
                    collapsed: self.explorer.collapsed.clone(),
                    growth: self.explorer.growth.clone(),
                    marked: self
                        .explorer
                        .multi
                        .iter()
                        .copied()
                        .chain(self.explorer.ai.iter().copied())
                        .collect(),
                    pending: self
                        .cleanup_items
                        .iter()
                        .filter(|i| i.selected)
                        .map(|i| i.node)
                        .collect(),
                    protected: self.persisted.prefs.protected.clone(),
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
                    .px(px(9.))
                    .pt(px(6.))
                    .pb(px(7.))
                    .bg(theme.window_bg)
                    .flex()
                    .flex_col()
                    .gap(px(theme.spacing))
                    .when_some(self.explorer_tools(theme, cx), |el, bar| el.child(bar))
                    .when(self.view_root != tree.root, |el| {
                        el.child(self.treemap_parent(theme, cx))
                    })
                    .when(vals.size[self.view_root as usize] == 0, |el| {
                        el.child(note("当前范围没有可显示的占用，请检查筛选条件。", theme))
                    })
                    .when(self.explorer.mode != Mode::List, |el| {
                        el.child(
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
                    })
                    .when(self.explorer.mode != Mode::Map, |el| {
                        el.child(self.directory_list(theme, cx))
                    })
                    .into_any_element()
            }
            MainTab::Software => self.software_view(theme, cx),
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
        let redline = check_hard_redline(&path).is_some();
        let hover_bg = t.text.opacity(0.04);
        let selected_bg = t.accent.opacity(if t.mode == ThemeMode::Light {
            0.12
        } else {
            0.22
        });
        let row_hover = if selected { selected_bg } else { hover_bg };
        column()
            .id(SharedString::from(format!("file-{id}")))
            .relative()
            .w_full()
            .gap(px(t.spacing - 1.))
            .px(px(12.))
            .py(px(t.spacing + 4.))
            .border_b_1()
            .border_color(t.border)
            .bg(if selected { selected_bg } else { gpui::rgba(0) })
            .when(selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(5.))
                        .bottom(px(5.))
                        .w(px(3.))
                        .rounded_r(px(3.))
                        .bg(t.accent),
                )
            })
            .cursor_pointer()
            .hover(move |s| s.bg(row_hover))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |a, e: &MouseDownEvent, _, cx| {
                    a.pick(id, e.modifiers.control, e.modifiers.shift);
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
                    .gap(px(8.))
                    .child(icons::node_icon(node.lname(), dir, redline, false, t))
                    .child(heading(node.name().to_string(), t).flex_1().truncate())
                    .child(label(tag, t).flex_shrink_0().text_color(t.accent)),
            )
            .child(label(subtitle, t).text_ellipsis_middle())
            .when(selected, |el| {
                el.child(
                    row()
                        .pt(px(2.))
                        .child(ghost(
                            format!("map-{id}"),
                            "分布图定位",
                            t,
                            cx,
                            move |a, _| a.locate_node(id),
                        ))
                        .child(link_btn(
                            format!("ask-{id}"),
                            "✦ 问 AI",
                            t,
                            cx,
                            move |a, _| a.analyze(id, true),
                        ))
                        .when(
                            !self.blocked(&path)
                                && check_hard_redline(&path).is_none()
                                && (!dir || classify_path(&path).is_some()),
                            |el| el.child(self.queue_button(id, &path, t, cx)),
                        ),
                )
            })
    }
    fn ranking(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let tree = self.tree.as_ref().unwrap();
        let vals = self.vals.as_ref().unwrap();
        let Some(ranking) = &self.ranking_cache else {
            return column()
                .p(px(12.))
                .child(note("正在整理大文件…", t))
                .into_any_element();
        };
        let count = ranking.count;
        let mut pane = scroll("ranking").child(
            row()
                .justify_between()
                .child(heading(
                    format!("当前目录 · {} 个文件", format_count(count as u64)),
                    t,
                ))
                .child(ghost(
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
        if !ranking.rows.is_empty() {
            let mut list = group_list(t);
            for &(id, size) in &ranking.rows {
                list = list.child(self.file_row(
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
            pane = pane.child(list);
        }
        pane.when(count > self.rank_limit, |el| {
            el.child(link_btn("more-files", "显示更多", t, cx, |a, _| {
                a.rank_limit += 50
            }))
        })
        .into_any_element()
    }
    fn changes_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let (baseline, excluded, changes) = self.period_data();
        let mut pane = scroll(format!(
            "changes-{}-{}",
            self.trends.days, self.trends.software
        ))
        .child(self.trend_view(t, cx));
        if self.trends.software {
            return pane
                .child(self.software_changes_view(t, cx))
                .into_any_element();
        }
        if self.trends.loading {
            return pane.child(note("正在比对目录快照…", t)).into_any_element();
        }
        if let Some(e) = &self.trends.period_error {
            return pane
                .child(note(format!("无法读取基准：{e}"), t).text_color(t.warning))
                .into_any_element();
        }
        if let Some(tree) = &self.tree
            && tree.nodes[tree.root as usize].flags
                & (space_core::scan::F_INCOMPLETE | space_core::model::F_DENIED)
                != 0
        {
            return pane
                .child(
                    note(
                        "扫描根目录未能完整读取，无法可靠对比。请核对访问权限并重新扫描。",
                        t,
                    )
                    .text_color(t.warning),
                )
                .into_any_element();
        }
        if excluded > 0 {
            pane = pane.child(
                note(
                    format!("已排除 {} 个读取不完整的范围及受影响的汇总。", excluded),
                    t,
                )
                .text_color(t.warning),
            );
        }
        if let Some(previous) = baseline {
            // Only top-level folders: summing parent and child deltas double counts growth.
            let (mut gain, mut loss) = (0u64, 0u64);
            for change in changes.iter().filter(|ch| !ch.rel_path.contains('/')) {
                if change.delta_bytes > 0 {
                    gain += change.delta_bytes as u64;
                } else {
                    loss += change.delta_bytes.unsigned_abs();
                }
            }
            pane = pane.child(note(
                format!(
                    "可比较的一级目录 · 新增 {} · 减少 {} · 净变化 {}{}",
                    format_bytes(gain),
                    format_bytes(loss),
                    if gain >= loss { "+" } else { "−" },
                    format_bytes(gain.abs_diff(loss))
                ),
                t,
            ));
            if changes.iter().any(|c| c.delta_bytes > 0) {
                pane = pane.child(
                    row()
                        .child(primary(
                            btn(
                                "explain-growth",
                                "✦ 诊断增长并生成清单",
                                t,
                                cx,
                                |a, _| a.analyze_growth(),
                            ),
                            t,
                        ))
                        .child(note(
                            format!("对比基准：{}", super::inspector::age(previous)),
                            t,
                        )),
                );
            }
        }
        if changes.is_empty() {
            pane = pane.child(note(
                if baseline.is_none() {
                    "暂无可比较的基准。按 F5 以相同权限重新扫描此范围即可比较。"
                } else {
                    "暂无明显变化"
                },
                t,
            ));
        }
        for ch in changes.iter().take(self.changes_limit) {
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
        pane.when(changes.len() > self.changes_limit, |el| {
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
                    format!(
                        "查找范围：{}",
                        tree.path_of(
                            self.active_dupes
                                .as_ref()
                                .map_or(self.view_root, |d| d.scope)
                        )
                        .display()
                    ),
                    t,
                )
                .text_ellipsis_middle(),
            );
        if let Some(task) = &self.active_dupes {
            let p = &task.progress;
            let (phase, fraction) = if p.collecting.load(Relaxed) {
                ("正在按大小筛选文件…".to_owned(), 0.)
            } else if p.comparing.load(std::sync::atomic::Ordering::Acquire) {
                let sampled = p.sampled_bytes.load(Relaxed);
                let done = p.bytes_done.load(Relaxed).saturating_sub(sampled);
                let total = p.bytes_total.load(Relaxed).saturating_sub(sampled);
                (
                    format!(
                        "完整比对 · {} 个文件 · {} / {}",
                        format_count(p.full_files.load(Relaxed)),
                        format_bytes(done),
                        format_bytes(total)
                    ),
                    done as f32 / total.max(1) as f32,
                )
            } else {
                let done = p.files_done.load(Relaxed);
                let total = p.files_total.load(Relaxed);
                (
                    format!(
                        "内容初筛 · {} / {} 个文件",
                        format_count(done),
                        format_count(total)
                    ),
                    done as f32 / total.max(1) as f32,
                )
            };
            pane = pane
                .child(meter(fraction.clamp(0., 1.), t.accent, t))
                .child(
                    row()
                        .child(note(phase, t))
                        .child(label(
                            format!(
                                "{:.1} 秒 · 已读取 {}",
                                task.started.elapsed().as_secs_f32(),
                                format_bytes(p.bytes_done.load(Relaxed))
                            ),
                            t,
                        ))
                        .child(btn("cancel-dupes", "停止查重", t, cx, |a, _| {
                            a.cancel_dupes()
                        })),
                );
            return pane.into_any_element();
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
            pane = pane.child(bar.child(primary(
                btn("start-dupes", "开始查重", t, cx, |a, _| {
                    a.start_dupes_scan()
                }),
                t,
            )));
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
                let batch = self.active_dupes.is_none() && self.can_batch_copies(g);
                for &id in &g.nodes {
                    let path = tree.path_of(id);
                    pane = pane.child(self.file_row(
                        id,
                        path.display().to_string(),
                        format_bytes(g.size),
                        t,
                        cx,
                    ));
                    if batch {
                        pane = pane.child(
                            btn(
                                format!("keep-{i}-{id}"),
                                "保留这份，其他副本加入待清理",
                                t,
                                cx,
                                move |a, _| a.keep_duplicate(i, id),
                            )
                            .text_color(t.accent),
                        );
                    }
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
        if let Some(idx) = self
            .cleanup_items
            .iter()
            .position(|i| std::path::Path::new(&i.path) == path)
        {
            return self.direct_button(idx, t, cx);
        }
        let title = if self.scans.restored {
            "刷新后处理"
        } else if classify_path(path).is_some() {
            "查看处理方式…"
        } else {
            "移入回收站…"
        };
        primary(
            btn(format!("single-{id}"), title, t, cx, move |a, _| {
                a.context_menu = None;
                if a.scans.restored {
                    a.rescan()
                } else {
                    a.review_manual_node(id)
                }
            }),
            t,
        )
    }

    pub(super) fn pending_button(
        id: String,
        selected: bool,
        t: AppleTheme,
        cx: &mut Context<Self>,
        toggle: impl Fn(&mut Self) + 'static,
    ) -> Stateful<Div> {
        let text = if selected {
            "☑ 已选 · 取消"
        } else {
            "☐ 批量选择"
        };
        ghost(id, text, t, cx, move |a, _| toggle(a)).text_color(if selected {
            t.accent
        } else {
            t.text_secondary
        })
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
            .w(px(216.))
            .p(px(6.))
            .gap(px(2.))
            .left(px(menu.x.min(self.viewport.0 - 224.)))
            .top(px(menu.y.min(self.viewport.1 - 348.)))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|a, _, _, cx| {
                a.close_context_menu();
                cx.notify();
            }))
            .child(
                div()
                    .px(px(8.))
                    .py(px(5.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(heading(n.name().to_string(), t).truncate()),
            );
        if n.is_dir() {
            popup = popup
                .child(
                    ghost("enter-dir", "进入目录", t, cx, move |a, _| {
                        a.locate_node(id)
                    })
                    .w_full()
                    .text_color(t.text),
                )
                .child(
                    ghost("expand", "展开 / 收起子项", t, cx, move |a, _| {
                        a.close_context_menu();
                        a.toggle_expand(id);
                    })
                    .w_full()
                    .text_color(t.text),
                );
        } else {
            popup = popup.child(
                ghost("open-file", "打开文件", t, cx, move |a, _| {
                    a.ctx_open_file(id)
                })
                .w_full()
                .text_color(t.text),
            );
        }
        popup = popup
            .child(
                ghost("open-dir", "资源管理器定位", t, cx, move |a, _| {
                    a.ctx_open_folder(id)
                })
                .w_full()
                .text_color(t.text),
            )
            .child(
                ghost("props", "属性…", t, cx, move |a, _| {
                    a.ctx_show_properties(id)
                })
                .w_full()
                .text_color(t.text),
            )
            .child(
                ghost("copy-path", "复制路径", t, cx, move |a, cx| {
                    a.ctx_copy_path(id, cx)
                })
                .w_full()
                .text_color(t.text),
            )
            .child(
                link_btn(
                    "ctx-ai",
                    "✦ 问 AI 能不能清理",
                    t,
                    cx,
                    move |a, _| a.analyze(id, true),
                )
                .w_full()
                .font_weight(gpui::FontWeight::SEMIBOLD),
            );
        if id != tree.root && !self.blocked(&path) {
            let protect = path.clone();
            let ignore = path.clone();
            popup = popup
                .child(div().h(px(1.)).w_full().my(px(2.)).bg(t.border))
                .child(
                    ghost("protect", "保护此路径", t, cx, move |a, _| {
                        a.exclude_path(protect.clone(), true)
                    })
                    .w_full(),
                )
                .child(
                    ghost("ignore", "忽略清理建议", t, cx, move |a, _| {
                        a.exclude_path(ignore.clone(), false)
                    })
                    .w_full(),
                );
        }
        if self.blocked(&path) {
            popup.child(note("已保护或忽略 · 设置中管理", t).px(px(8.)).py(px(4.)))
        } else if let Some(reason) = check_hard_redline(&path) {
            popup.child(note(reason, t).text_color(t.danger).px(px(8.)).py(px(4.)))
        } else {
            let can_clean = id != tree.root && (!n.is_dir() || classify_path(&path).is_some());
            let can_junction = !self.scans.restored && self.can_junction_relocate(id);
            if can_clean || can_junction {
                popup = popup.child(div().h(px(1.)).w_full().my(px(2.)).bg(t.border));
            }
            if can_clean {
                popup = popup.child(self.queue_button(id, &path, t, cx).w_full());
            }
            if can_junction {
                popup = popup.child(
                    ghost(
                        "ctx-junction",
                        "🔗 跨盘迁移（建软链接）…",
                        t,
                        cx,
                        move |a, _| a.review_junction_node(id),
                    )
                    .w_full()
                    .text_color(t.accent),
                );
            }
            popup
        }
    }
}
