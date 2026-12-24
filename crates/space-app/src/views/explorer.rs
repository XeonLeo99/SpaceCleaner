use super::*;
use crate::app::explorer::{Mode, Paint};

impl SpaceCleanerApp {
    pub(super) fn explorer_tools(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let e = &self.explorer;
        let mut bar = row().gap(px(3.));
        for (mode, name) in [
            (Mode::Map, "分布图"),
            (Mode::Mixed, "混合"),
            (Mode::List, "列表"),
        ] {
            bar = bar.child(
                btn(name, name, t, cx, move |a, _| {
                    a.explorer.group = None;
                    a.explorer.mode = mode;
                })
                .py(px(2.))
                .px(px(5.))
                .when(e.mode == mode, |el| {
                    el.bg(t.accent_soft).text_color(t.accent)
                }),
            );
        }
        bar = bar.child(
            btn(
                "size-mode",
                if e.logical {
                    "逻辑大小"
                } else {
                    "磁盘占用"
                },
                t,
                cx,
                |a, _| {
                    a.explorer.logical = !a.explorer.logical;
                    a.recompute_values();
                },
            )
            .py(px(2.))
            .px(px(5.)),
        );
        if e.mode != Mode::List {
            bar = bar.child(
                btn(
                    "paint",
                    match e.paint {
                        Paint::Folders => "目录色 ▾",
                        Paint::Risk => "风险色 ▾",
                        Paint::Kind => "类型色 ▾",
                        Paint::Growth => "增长色 ▾",
                    },
                    t,
                    cx,
                    |a, _| {
                        a.explorer.paint = match a.explorer.paint {
                            Paint::Folders => Paint::Risk,
                            Paint::Risk => Paint::Kind,
                            Paint::Kind => Paint::Growth,
                            Paint::Growth => Paint::Folders,
                        }
                    },
                )
                .py(px(2.))
                .px(px(5.))
                .tooltip(tooltip(
                    "切换：目录 / 清理风险 / 文件类型 / 近期增长".into(),
                    t,
                )),
            );
            match e.paint {
                Paint::Risk => {
                    bar = bar.child(note("绿 低风险 · 黄 需确认 · 红 保护 · 灰 未知", t))
                }
                Paint::Growth => bar = bar.child(note("橙 增长 · 蓝 减少 · 灰 无变化", t)),
                Paint::Kind => bar = bar.child(note("按扩展名分组着色", t)),
                _ => {}
            }
        }
        if !e.multi.is_empty() {
            bar = bar.child(
                row()
                    .child(label(format!("已选 {} 项", e.multi.len()), t))
                    .child(btn("batch-ai", "批量分析", t, cx, |a, _| a.batch_ai()))
                    .child(primary(
                        btn("batch-add", "加入待清理", t, cx, |a, _| {
                            a.queue_multiple()
                        }),
                        t,
                    ))
                    .child(btn("reset-pick", "取消", t, cx, |a, _| {
                        a.explorer.multi.clear()
                    })),
            );
        }
        bar
    }

    pub(super) fn directory_list(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let e = &self.explorer;
        let tree = self.tree.as_ref().unwrap();
        let vals = self.vals.as_ref().unwrap();
        let mut list = scroll(format!("directory-{}-{:?}", self.view_root, e.group))
            .p(px(0.))
            .gap(px(0.));
        let selected = self.selected_node;
        let mut ids = e.rows.iter().take(e.limit).copied().collect::<Vec<_>>();
        if let Some(id) = selected
            && tree.nodes[id as usize].parent == e.group.map_or(self.view_root, |g| g.0)
            && !ids.contains(&id)
            && e.rows.contains(&id)
        {
            ids.insert(0, id);
        }
        let mut title = row().flex_nowrap().child(
            label(
                if let Some((_, n)) = e.group {
                    format!("聚合项目 · {n} 项")
                } else {
                    format!("名称 · {} 项", e.rows.len())
                },
                t,
            )
            .flex_1(),
        );
        if e.group.is_some() {
            title = title.child(btn("exit-group", "全部子项", t, cx, |a, _| {
                a.explorer.group = None
            }));
        }
        title = title
            .child(label(
                if e.logical {
                    "逻辑大小"
                } else {
                    "磁盘占用"
                },
                t,
            ))
            .child(label("占比", t).w(px(50.)).text_right());
        for id in ids {
            let n = &tree.nodes[id as usize];
            let path = tree.path_of(id);
            let bytes = vals.size[id as usize];
            let pct = 100. * bytes as f64 / vals.size[self.view_root as usize].max(1) as f64;
            let chosen = selected == Some(id) || e.multi.contains(&id);
            let dir = n.is_dir();
            list = list.child(
                row()
                    .id(SharedString::from(format!("child-{id}")))
                    .flex_nowrap()
                    .px(px(5.))
                    .py(px(t.spacing))
                    .rounded(px(4.))
                    .bg(if chosen { t.accent_soft } else { t.window_bg })
                    .cursor_pointer()
                    .hover(|el| el.bg(t.card_muted))
                    .tooltip(tooltip(path.display().to_string(), t))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |a, ev: &MouseDownEvent, _, cx| {
                            a.active_field = ActiveField::None;
                            a.pick(id, ev.modifiers.control, ev.modifiers.shift);
                            if ev.click_count == 2 {
                                if dir {
                                    a.navigate_to(id);
                                } else {
                                    a.ctx_open_folder(id);
                                }
                            }
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |a, ev: &MouseDownEvent, _, cx| {
                            a.open_context_menu(id, ev.position.x.into(), ev.position.y.into());
                            cx.notify();
                        }),
                    )
                    .child(
                        label(
                            format!(
                                "{} {}",
                                if e.multi.contains(&id) {
                                    "✓"
                                } else if dir {
                                    "▸"
                                } else {
                                    "·"
                                },
                                n.name()
                            ),
                            t,
                        )
                        .text_color(if chosen { t.accent } else { t.text })
                        .flex_1()
                        .text_ellipsis_middle(),
                    )
                    .child(label(format_bytes(bytes), t).flex_shrink_0())
                    .child(label(format!("{pct:.1}%"), t).w(px(50.)).text_right()),
            );
        }
        if e.rows.len() > e.limit {
            list = list.child(btn("more-children", "显示更多", t, cx, |a, _| {
                a.explorer.limit += 100
            }));
        }
        let height = e
            .split_height
            .unwrap_or(self.viewport.1 * 0.28)
            .min((self.viewport.1 - 245.).max(70.));
        column()
            .flex_1()
            .min_h_0()
            .gap(px(2.))
            .when(e.mode == Mode::Mixed, |el| {
                el.flex_none().h(px(height)).max_h(relative(0.68)).child(
                    div()
                        .id("mix-divider")
                        .flex_shrink_0()
                        .h(px(5.))
                        .w_full()
                        .rounded(px(3.))
                        .bg(t.border)
                        .hover(|el| el.bg(t.accent_soft))
                        .cursor(CursorStyle::ResizeRow)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |a, ev: &MouseDownEvent, _, cx| {
                                if ev.click_count == 2 {
                                    a.explorer.split_height = None;
                                } else {
                                    a.explorer.split_drag = Some((ev.position.y.into(), height));
                                }
                                cx.notify();
                            }),
                        ),
                )
            })
            .child(title)
            .child(list)
            .into_any_element()
    }
}
