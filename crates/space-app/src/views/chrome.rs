use super::*;

fn fit_widths(width: f32, mut left: f32, mut right: f32, drag: Option<SplitterKind>) -> (f32, f32) {
    let excess = (left + right + 350. - width).max(0.);
    if drag == Some(SplitterKind::Right) {
        right = (right - excess).max(250.);
    } else if left > 0. {
        left = (left - excess).max(160.);
    }
    if right > 0. {
        right = right.min((width - left - 350.).max(250.));
    }
    if left > 0. {
        left = left.min((width - right - 350.).max(160.));
    }
    (left, right)
}

impl SpaceCleanerApp {
    pub(crate) fn fit_panels(&mut self) {
        let (left, right) = self.persisted.panel_widths.unwrap_or((200., 360.));
        let drag = self.splitter_drag.map(|s| s.kind);
        if drag.is_none() {
            self.sidebar_width = left.clamp(160., 420.);
            self.inspector_width = right.clamp(250., 560.);
        }
        let (l, r) = fit_widths(
            self.viewport.0,
            if self.show_sidebar {
                self.sidebar_width
            } else {
                0.
            },
            if self.show_inspector {
                self.inspector_width
            } else {
                0.
            },
            drag,
        );
        if self.show_sidebar {
            self.sidebar_width = l;
        }
        if self.show_inspector {
            self.inspector_width = r;
        }
    }
    fn center_width(&self) -> f32 {
        self.viewport.0
            - if self.show_sidebar {
                self.sidebar_width + 5.
            } else {
                0.
            }
            - if self.show_inspector {
                self.inspector_width + 5.
            } else {
                0.
            }
    }
    pub(crate) fn render_toolbar(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let wide = self.viewport.0 >= 1140.;
        let tabs = [
            (MainTab::Treemap, "空间分析"),
            (MainTab::Software, "软件占用"),
            (MainTab::Ranking, "大文件"),
            (MainTab::Changes, "空间变化"),
            (MainTab::Dupes, "重复文件"),
            (MainTab::Cleanup, "清理中心"),
        ];
        row()
            .justify_between()
            .w_full()
            .px(px(12.))
            .py(px(t.spacing + 1.))
            .bg(t.toolbar_bg)
            .border_b_1()
            .border_color(t.border)
            .child(
                row()
                    .child(render_brand_logo())
                    .when(wide, |el| el.child(heading("SpaceCleaner", t)))
                    .child(btn(
                        "side-toggle",
                        if self.show_sidebar {
                            "收起磁盘"
                        } else {
                            "磁盘"
                        },
                        t,
                        cx,
                        |a, _| a.show_sidebar = !a.show_sidebar,
                    )),
            )
            .child(
                row()
                    .p(px(3.))
                    .gap(px(2.))
                    .rounded(px(10.))
                    .bg(t.card_muted)
                    .children(tabs.into_iter().map(|(tab, title)| {
                        btn(format!("tab-{title}"), title, t, cx, move |a, _| {
                            a.tab = tab;
                            a.context_menu = None;
                            a.hovered_node = None;
                        })
                        .when(self.viewport.0 < 940., |b| b.px(px(5.)))
                        .when(self.tab == tab, |el| {
                            el.bg(t.card_bg)
                                .text_color(t.accent)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                        })
                    })),
            )
            .child(
                row()
                    .child(btn(
                        "inspector-toggle",
                        if self.show_inspector {
                            "收起助手"
                        } else {
                            "详情 / AI"
                        },
                        t,
                        cx,
                        |a, _| a.show_inspector = !a.show_inspector,
                    ))
                    .child(btn("settings", "设置", t, cx, |a, _| a.open_settings()))
                    .when(wide, |el| {
                        el.child(btn(
                            "theme",
                            if self.theme_mode == ThemeMode::Light {
                                "深色"
                            } else {
                                "浅色"
                            },
                            t,
                            cx,
                            |a, _| a.toggle_theme(),
                        ))
                    }),
            )
    }
    pub(super) fn toggle_theme(&mut self) {
        self.theme_mode = match self.theme_mode {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
        self.persisted.prefs.dark = self.theme_mode == ThemeMode::Dark;
        self.save_preferences();
    }

    pub(crate) fn render_sidebar(&self, t: AppleTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let compact = self.sidebar_width < 210.;
        let mut pane = scroll("disks")
            .flex_none()
            .w(px(self.sidebar_width))
            .gap(px(t.spacing + 2.))
            .h_full()
            .p(px(10.))
            .bg(t.sidebar_bg)
            .child(heading("本地磁盘", t));
        for (i, d) in self.drives.iter().enumerate() {
            use crate::app::workspace::same_scope;
            let root = d.root.clone();
            let scan = root.clone();
            let diag = root.clone();
            let current = self
                .active_scan
                .as_ref()
                .map(|scan| &scan.target)
                .or_else(|| self.tree.as_ref().map(|tree| &tree.root_path))
                .is_some_and(|p| same_scope(p, &root));
            let state = if self
                .active_scan
                .as_ref()
                .is_some_and(|s| same_scope(&s.target, &root))
            {
                "扫描中".to_owned()
            } else if self
                .background_scan
                .as_ref()
                .is_some_and(|s| same_scope(&s.target, &root))
            {
                "后台扫描中".to_owned()
            } else if let Some(time) = self.scans.timestamp(&root) {
                format!("{}扫描 · 点击复用，↻ 重扫", super::inspector::age(time))
            } else {
                "点击扫描".to_owned()
            };
            let ratio = d.used as f32 / d.total.max(1) as f32;
            let low = self.space_low(d.letter, d.avail);
            let color = if low { t.danger } else { t.accent };
            let name = if d.label.is_empty() {
                "本地磁盘"
            } else {
                &d.label
            };
            let title = row()
                .flex_nowrap()
                .gap(px(3.))
                .child(heading(format!("{}:", d.letter), t).flex_shrink_0())
                .child(label(name.to_owned(), t).flex_1())
                .child(
                    btn(
                        format!("diag-{i}"),
                        if compact { "AI" } else { "✦ AI" },
                        t,
                        cx,
                        move |a, _| a.open_scope(diag.clone(), true),
                    )
                    .text_color(t.accent)
                    .bg(t.accent_soft)
                    .px(px(5.))
                    .py(px(1.))
                    .tooltip(tooltip("诊断整个磁盘".into(), t)),
                )
                .child(
                    btn(format!("scan-{i}"), "↻", t, cx, move |a, _| {
                        a.start_scan(scan.clone())
                    })
                    .px(px(4.))
                    .py(px(1.))
                    .tooltip(tooltip("重新扫描".into(), t)),
                );
            let usage = row()
                .gap(px(3.))
                .justify_between()
                .child(label(format!("可用 {}", format_bytes(d.avail)), t).flex_shrink_0())
                .child(label(format!("共 {}", format_bytes(d.total)), t).flex_shrink_0());
            pane = pane.child(
                card(t)
                    .gap(px(t.spacing))
                    .p(px(t.spacing + 2.))
                    .border_color(if current {
                        t.accent
                    } else if low {
                        t.danger
                    } else {
                        t.border
                    })
                    .child(
                        column()
                            .gap(px(t.spacing))
                            .id(SharedString::from(format!("drive-{i}")))
                            .cursor_pointer()
                            .tooltip(tooltip(
                                format!(
                                    "{name} ({}:) · {} · 共 {}\n{state}",
                                    d.letter,
                                    d.fs_name,
                                    format_bytes(d.total)
                                ),
                                t,
                            ))
                            .on_click(cx.listener(move |a, _, _, cx| {
                                a.open_scope(root.clone(), false);
                                cx.notify();
                            }))
                            .child(title)
                            .child(meter(ratio, color, t))
                            .child(usage),
                    )
                    .child(self.alert_control(d.letter, d.avail, true, t, cx)),
            );
        }
        pane = pane.child(heading("快捷位置", t));
        if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
            for (title, path) in [
                ("用户目录", home.clone()),
                ("下载", home.join("Downloads")),
                ("桌面", home.join("Desktop")),
            ] {
                pane = pane.child(
                    btn(title, title, t, cx, move |a, _| {
                        a.open_scope(path.clone(), false)
                    })
                    .bg(t.card_bg),
                );
            }
        }
        pane = pane.child(
            btn("choose-folder", "选择文件夹…", t, cx, |a, cx| {
                a.choose_folder(cx)
            })
            .text_color(t.accent),
        );
        if !self.persisted.recent_paths.is_empty() {
            pane = pane.child(heading("最近扫描", t));
        }
        for (i, path) in self.persisted.recent_paths.iter().cloned().enumerate() {
            pane = pane.child(
                btn(
                    format!("recent-{i}"),
                    path.display().to_string(),
                    t,
                    cx,
                    move |a, _| a.open_scope(path.clone(), false),
                )
                .text_ellipsis_middle(),
            );
        }
        if self.scans.inactive_count() > 0 {
            pane = pane.child(
                btn(
                    "release-caches",
                    format!("释放闲置缓存 · {} 个", self.scans.inactive_count()),
                    t,
                    cx,
                    |a, _| {
                        a.scans.clear_inactive();
                        a.set_notice("已移除闲置扫描缓存，切回时将重新扫描");
                    },
                )
                .tooltip(tooltip(
                    "释放其他扫描范围的内存，保留当前视图、待清理清单和历史记录。".into(),
                    t,
                )),
            );
        }
        let mut modes = row();
        for preset in [
            DetailPreset::Coarse,
            DetailPreset::Balanced,
            DetailPreset::Fine,
        ] {
            modes = modes.child(
                btn(preset.label(), preset.label(), t, cx, move |a, _| {
                    a.detail = preset
                })
                .px(px(5.))
                .when(self.detail == preset, |el| primary(el, t)),
            );
        }
        pane.child(heading("视图细节", t)).child(modes).child(btn(
            "speed",
            if self.elevated {
                if self.prefer_mft {
                    "极速扫描 · 开"
                } else {
                    "极速扫描 · 关"
                }
            } else if self.elev_busy {
                "等待授权…"
            } else {
                "启用极速扫描"
            },
            t,
            cx,
            |a, _| {
                if a.elevated {
                    a.toggle_mft_mode()
                } else if !a.cleanup_busy {
                    a.trigger_uac_relaunch()
                }
            },
        ))
    }
    pub(crate) fn render_nav_bar(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let tree = self.tree.as_ref().unwrap();
        let mut id = self.view_root;
        let mut crumbs = vec![];
        loop {
            let n = &tree.nodes[id as usize];
            crumbs.push((id, n.name().to_string()));
            if id == tree.root {
                break;
            }
            id = n.parent;
        }
        let search = matches!(self.tab, MainTab::Treemap | MainTab::Ranking);
        let narrow = self.center_width() < 550.;
        let editing =
            search && narrow && (self.active_field == ActiveField::Filter || self.show_filters);
        let mut nav = row().flex_nowrap().w_full().px(px(8.)).py(px(t.spacing));
        if !editing {
            nav = nav
                .child(btn("back", "←", t, cx, |a, _| a.navigate_back()).opacity(
                    if self.history_back.is_empty() {
                        0.4
                    } else {
                        1.
                    },
                ))
                .child(
                    btn("forward", "→", t, cx, |a, _| a.navigate_forward()).opacity(
                        if self.history_forward.is_empty() {
                            0.4
                        } else {
                            1.
                        },
                    ),
                )
                .child(btn("up", "↑", t, cx, |a, _| a.open_parent()))
                .child(btn("reload", "↻", t, cx, |a, _| a.rescan()));
            let count = (((self.center_width() - 340.) / 110.) as usize).clamp(1, 5);
            let mut path = row().flex_1().flex_nowrap().overflow_hidden().gap(px(2.));
            for (id, name) in crumbs.into_iter().take(count).rev() {
                path = path.child(
                    btn(format!("crumb-{id}"), name, t, cx, move |a, _| {
                        a.navigate_to(id)
                    })
                    .flex_shrink_1()
                    .text_ellipsis_middle()
                    .px(px(5.))
                    .bg(t.window_bg)
                    .text_color(t.accent)
                    .tooltip(tooltip(tree.path_of(id).display().to_string(), t)),
                );
            }
            nav = nav.child(path);
        }
        if !search {
            return nav;
        }
        if !narrow || editing {
            nav = nav.child(
                row()
                    .flex_nowrap()
                    .when(narrow, |el| el.flex_1())
                    .when(!narrow, |el| el.w(px(162.)))
                    .child(self.field(ActiveField::Filter, "搜索 · Ctrl+F", t, cx)),
            );
        } else {
            nav = nav.child(
                div()
                    .id("focus-search")
                    .cursor_pointer()
                    .text_xs()
                    .text_color(t.accent)
                    .on_click(cx.listener(|a, _, w, cx| a.focus_field(ActiveField::Filter, w, cx)))
                    .child("搜索"),
            );
        }
        if self.filter_idx.is_some() || !self.applied_query.is_empty() {
            nav = nav.child(btn("clear", "清除", t, cx, |a, _| {
                a.filter_input.clear();
                a.apply_filter(None);
            }));
        }
        nav = nav.child(
            btn("presets", "筛选 ▾", t, cx, |a, _| {
                a.show_filters = !a.show_filters
            })
            .when(self.show_filters, |el| el.text_color(t.accent)),
        );
        let mut bar = column().gap(px(0.)).child(nav);
        if self.show_filters {
            let mut presets = row().w_full();
            for (idx, f) in PRESET_FILTERS.iter().enumerate() {
                presets = presets.child(
                    btn(format!("filter-{idx}"), f.label, t, cx, move |a, _| {
                        a.show_filters = false;
                        a.apply_filter(Some(idx));
                    })
                    .when(self.filter_idx == Some(idx), |el| primary(el, t)),
                );
            }
            let mut rules = row().child(note("组合条件", t));
            for (name, expr) in [
                ("大于 100 MB", ">100mb"),
                ("大于 1 GB", ">1gb"),
                ("近 7 天修改", "modified<7d"),
                ("近 30 天新增", "added<30d"),
                ("隐藏文件", "hidden"),
            ] {
                rules = rules.child(
                    btn(format!("rule-{name}"), name, t, cx, move |a, _| {
                        let mut terms: Vec<_> = a
                            .filter_input
                            .split(';')
                            .filter(|v| !v.is_empty())
                            .collect();
                        if terms.contains(&expr) {
                            terms.retain(|v| *v != expr);
                        } else {
                            if expr.starts_with('>') {
                                terms.retain(|v| !v.starts_with('>'));
                            }
                            terms.push(expr);
                        }
                        a.filter_input = terms.join(";");
                        a.apply_filter(None);
                    })
                    .when(self.applied_query.split(';').any(|v| v == expr), |el| {
                        primary(el, t)
                    }),
                );
            }
            bar = bar.child(
                column()
                    .id("filters")
                    .max_h(px(136.))
                    .overflow_y_scroll()
                    .w_full()
                    .child(presets)
                    .child(rules)
                    .child(note(
                        "文件类型 *.log · 路径 /cache/ · 用分号组合，仅影响当前视图",
                        t,
                    )),
            );
        }
        bar
    }
    pub(crate) fn render_status_bar(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let mut message = self.status_notice.clone().unwrap_or_default();
        if let (Some(tree), Some(vals), Some(id)) = (&self.tree, &self.vals, self.hovered_node) {
            message = format!(
                "{} · {}",
                tree.path_of(id).display(),
                format_bytes(vals.size[id as usize])
            );
        }
        if self.stale_tree {
            message = "磁盘内容已变化，请等待重新扫描或按 F5 刷新".into();
        }
        let pending = self.cleanup_items.iter().filter(|i| i.selected);
        let count = pending.clone().count() + self.parked.values().map(Vec::len).sum::<usize>();
        let bytes = pending
            .chain(self.parked.values().flatten())
            .map(|i| i.bytes)
            .sum();
        let mut status = row()
            .flex_nowrap()
            .px(px(12.))
            .py(px(4.))
            .bg(t.toolbar_bg)
            .border_t_1()
            .border_color(t.border)
            .child(label(message, t).flex_1());
        if self.cleanup_busy {
            let p = &self.cleanup_progress;
            let total = p.total.load(Relaxed);
            if total > 0 {
                status = status.child(btn(
                    "stop-clean",
                    format!("处理中 {}/{total} · 停止", p.done.load(Relaxed)),
                    t,
                    cx,
                    |a, _| a.cleanup_progress.cancel.store(true, Relaxed),
                ));
            }
        }
        status.child(
            btn(
                "pending",
                format!("待清理 {count} 项 · {} →", format_bytes(bytes)),
                t,
                cx,
                |a, _| a.center(CleanupPage::Pending),
            )
            .text_color(t.accent),
        )
    }
    pub(crate) fn render_toast(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        row()
            .flex_nowrap()
            .child(label(self.status_notice.clone().unwrap_or_default(), t).flex_shrink_1())
            .when(self.undo_pending.is_some(), |el| {
                el.child(
                    btn("undo-pending", "撤销", t, cx, |a, _| {
                        if let Some(path) = a.undo_pending.take()
                            && let Some(idx) = a.cleanup_items.iter().position(|i| i.path == path)
                        {
                            a.toggle_pending(idx);
                            a.undo_pending = None;
                        }
                    })
                    .text_color(t.accent),
                )
            })
            .absolute()
            .bottom(px(48.))
            .left(px(12.))
            .max_w(relative(0.8))
            .px(px(14.))
            .py(px(8.))
            .bg(t.card_bg)
            .rounded(px(9.))
            .shadow_md()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn simultaneous_panel_resize_preserves_the_canvas() {
        for w in [780., 900., 1340., 1600.] {
            for drag in [None, Some(SplitterKind::Left), Some(SplitterKind::Right)] {
                let (l, r) = fit_widths(w, 420., 560., drag);
                assert!(l >= 160. && r >= 250. && w - l - r >= 350.);
            }
        }
    }
}
