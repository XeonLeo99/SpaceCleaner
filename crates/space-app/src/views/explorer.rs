use super::*;
use crate::app::explorer::{Mode, Paint};

impl SpaceCleanerApp {
    pub(super) fn explorer_tools(&self, t: AppleTheme, cx: &mut Context<Self>) -> Option<Div> {
        let e = &self.explorer;
        let show_legend = e.mode != Mode::List && e.paint != Paint::Folders;
        let show_batch = !e.multi.is_empty();
        if !show_legend && !show_batch {
            return None;
        }
        let mut bar = row().justify_between().gap(px(6.)).py(px(1.));
        if show_legend {
            let legend = match e.paint {
                Paint::Risk => "风险色：绿 低风险 · 黄 需确认 · 红 保护 · 灰 未知",
                Paint::Growth => "增长色：橙 增长 · 蓝 减少 · 灰 无变化",
                Paint::Kind => "类型色：按扩展名分组着色",
                Paint::Folders => "",
            };
            bar = bar.child(note(legend, t));
        }
        if show_batch {
            bar = bar.child(
                row()
                    .child(label(format!("已选 {} 项", e.multi.len()), t))
                    .child(link_btn("batch-ai", "✦ 批量分析", t, cx, |a, _| {
                        a.batch_ai()
                    }))
                    .child(primary(
                        btn("batch-add", "加入待清理", t, cx, |a, _| {
                            a.queue_multiple()
                        }),
                        t,
                    ))
                    .child(ghost("reset-pick", "取消", t, cx, |a, _| {
                        a.explorer.multi.clear()
                    })),
            );
        }
        Some(bar)
    }

    pub(super) fn directory_list(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let e = &self.explorer;
        let tree = self.tree.as_ref().unwrap();
        let vals = self.vals.as_ref().unwrap();
        let wide = self.center_width();
        let show_kind = wide >= 560.;
        let show_age = wide >= 720.;
        let show_bar = wide >= 500.;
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

        let header = row()
            .flex_nowrap()
            .w_full()
            .px(px(12.))
            .py(px(7.))
            .gap(px(10.))
            .bg(t.toolbar_bg)
            .border_b_1()
            .border_color(t.border_strong)
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        label(
                            if let Some((_, n)) = e.group {
                                format!("聚合小项 · {n} 项")
                            } else {
                                format!("名称 · {} 项", e.rows.len())
                            },
                            t,
                        )
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(t.text_tertiary),
                    )
                    .when(e.group.is_some(), |r| {
                        r.child(
                            link_btn("exit-group", "返回全部子项", t, cx, |a, _| {
                                a.explorer.group = None
                            })
                            .py(px(1.)),
                        )
                    }),
            )
            .when(show_kind, |r| {
                r.child(
                    label("类型 / 项数", t)
                        .w(px(78.))
                        .text_right()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(t.text_tertiary),
                )
            })
            .when(show_age, |r| {
                r.child(
                    label("修改时间", t)
                        .w(px(74.))
                        .text_right()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(t.text_tertiary),
                )
            })
            .child(
                label(if e.logical { "逻辑大小" } else { "磁盘占用" }, t)
                    .w(px(86.))
                    .text_right()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.text_tertiary),
            )
            .child(
                label("占比", t)
                    .w(px(if show_bar { 126. } else { 56. }))
                    .text_right()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.text_tertiary),
            );

        let root_total = vals.size[self.view_root as usize].max(1) as f64;
        let hover_bg = t.text.opacity(0.045);
        let zebra_bg = t.text.opacity(0.018);

        for (row_idx, id) in ids.iter().copied().enumerate() {
            let n = &tree.nodes[id as usize];
            let path = tree.path_of(id);
            let bytes = vals.size[id as usize];
            let ratio = (bytes as f64 / root_total).clamp(0.0, 1.0) as f32;
            let pct = ratio * 100.0;
            let multi_picked = e.multi.contains(&id);
            let chosen = selected == Some(id) || multi_picked;
            let dir = n.is_dir();
            let redline = check_hard_redline(&path).is_some();
            let kind_text = if dir {
                format!("{} 项", format_count(vals.files[id as usize].into()))
            } else {
                n.lname()
                    .rsplit_once('.')
                    .map(|(_, ext)| ext.to_ascii_uppercase())
                    .filter(|s| !s.is_empty() && s.len() <= 6)
                    .unwrap_or_else(|| "文件".into())
            };
            let bar_color = if redline {
                t.text_tertiary
            } else if pct >= 35.0 {
                t.danger
            } else if pct >= 12.0 {
                t.warning
            } else {
                t.accent
            };
            let row_bg = if chosen {
                t.accent_soft
            } else if row_idx % 2 == 1 {
                zebra_bg
            } else {
                gpui::rgba(0)
            };

            list = list.child(
                row()
                    .id(SharedString::from(format!("child-{id}")))
                    .flex_nowrap()
                    .w_full()
                    .px(px(12.))
                    .py(px((t.spacing + 2.0).max(6.0)))
                    .gap(px(10.))
                    .border_b_1()
                    .border_color(t.border)
                    .when(chosen, |el| el.border_l_2().border_color(t.accent))
                    .bg(row_bg)
                    .cursor_pointer()
                    .hover(move |el| el.bg(hover_bg))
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
                        row()
                            .flex_1()
                            .min_w_0()
                            .flex_nowrap()
                            .gap(px(7.))
                            .child(
                                div()
                                    .w(px(16.))
                                    .h(px(16.))
                                    .rounded(px(4.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .bg(if multi_picked {
                                        t.accent
                                    } else if dir {
                                        t.accent_soft
                                    } else {
                                        t.card_muted
                                    })
                                    .text_color(if multi_picked {
                                        gpui::rgb(0xffffff)
                                    } else if dir {
                                        t.accent
                                    } else {
                                        t.text_tertiary
                                    })
                                    .child(if multi_picked {
                                        "✓"
                                    } else if dir {
                                        "▸"
                                    } else {
                                        "·"
                                    }),
                            )
                            .child(
                                label(n.name().to_owned(), t)
                                    .flex_1()
                                    .font_weight(if dir {
                                        gpui::FontWeight::SEMIBOLD
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(if chosen { t.accent } else { t.text })
                                    .text_ellipsis_middle(),
                            )
                            .when(redline, |r| {
                                r.child(
                                    label("保护", t)
                                        .flex_shrink_0()
                                        .px(px(5.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(t.danger_soft)
                                        .text_color(t.danger),
                                )
                            }),
                    )
                    .when(show_kind, |r| {
                        r.child(
                            label(kind_text, t)
                                .w(px(78.))
                                .text_right()
                                .flex_shrink_0()
                                .text_color(t.text_tertiary),
                        )
                    })
                    .when(show_age, |r| {
                        r.child(
                            label(super::inspector::age(n.mtime), t)
                                .w(px(74.))
                                .text_right()
                                .flex_shrink_0()
                                .text_color(t.text_tertiary),
                        )
                    })
                    .child(
                        label(format_bytes(bytes), t)
                            .w(px(86.))
                            .text_right()
                            .flex_shrink_0()
                            .when(pct >= 5.0, |el| el.font_weight(gpui::FontWeight::SEMIBOLD))
                            .text_color(t.text),
                    )
                    .child(
                        row()
                            .flex_nowrap()
                            .justify_end()
                            .gap(px(8.))
                            .w(px(if show_bar { 126. } else { 56. }))
                            .flex_shrink_0()
                            .when(show_bar, |r| {
                                r.child(div().w(px(62.)).child(meter(ratio, bar_color, t)))
                            })
                            .child(
                                label(format!("{pct:.1}%"), t)
                                    .w(px(52.))
                                    .text_right()
                                    .text_color(t.text_secondary),
                            ),
                    ),
            );
        }
        if e.rows.len() > e.limit {
            list = list.child(
                div()
                    .w_full()
                    .py(px(8.))
                    .px(px(12.))
                    .flex()
                    .justify_center()
                    .child(link_btn(
                        "more-children",
                        format!(
                            "加载更多（已显示 {} / {} 项）",
                            e.limit.min(e.rows.len()),
                            e.rows.len()
                        ),
                        t,
                        cx,
                        |a, _| a.explorer.limit += 100,
                    )),
            );
        }
        let table = group_list(t)
            .flex_1()
            .min_h_0()
            .w_full()
            .shadow(pill_shadow(t))
            .child(header)
            .child(list);

        let height = e
            .split_height
            .unwrap_or(self.viewport.1 * 0.28)
            .min((self.viewport.1 - 245.).max(70.));
        column()
            .flex_1()
            .min_h_0()
            .gap(px(0.))
            .when(e.mode == Mode::Mixed, |el| {
                el.flex_none().h(px(height)).max_h(relative(0.68)).child(
                    div()
                        .id("mix-divider")
                        .flex_shrink_0()
                        .h(px(10.))
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor(CursorStyle::ResizeRow)
                        .hover(|el| el.bg(t.accent_soft))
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
                        )
                        .child(
                            div()
                                .w(px(36.))
                                .h(px(3.))
                                .rounded(px(999.))
                                .bg(t.border_strong),
                        ),
                )
            })
            .child(table)
            .into_any_element()
    }
}
