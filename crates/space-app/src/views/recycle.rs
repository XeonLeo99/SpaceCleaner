use super::*;

impl SpaceCleanerApp {
    pub(super) fn recycle_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let bin = &self.recycle;
        let mut body = column().gap(px(10.));
        let mut tools = row()
            .justify_between()
            .child(heading("🗑️ Windows 回收站", t));
        if !bin.loading && !bin.working && !self.cleanup_busy {
            tools = tools.child(btn("refresh-bin", "刷新", t, cx, |a, _| {
                a.reload_recycle_bin()
            }));
        }
        body = body.child(tools);
        if let Some((ok, text)) = &bin.feedback {
            body = body.child(note(text.clone(), t).text_color(if *ok {
                t.success
            } else {
                t.danger
            }));
        }
        if bin.working {
            return body.child(note("正在处理所选项目…", t));
        }
        if bin.loading {
            return body.child(note("正在读取系统回收站…", t));
        }
        if let Some(error) = &bin.error {
            return body.child(note(format!("读取失败：{error}"), t).text_color(t.danger));
        }
        if !bin.loaded {
            return body;
        }
        if bin.skipped > 0 {
            body = body.child(
                note(format!("有 {} 项无法读取，未计入统计。", bin.skipped), t)
                    .text_color(t.warning),
            );
        }
        if bin.entries.is_empty() {
            return body.child(note(
                if bin.skipped > 0 {
                    "没有可显示的项目。"
                } else {
                    "回收站是空的。"
                },
                t,
            ));
        }
        let total = bin
            .entries
            .iter()
            .filter_map(|e| e.size)
            .fold(0u64, u64::saturating_add);
        let partial = bin.entries.iter().any(|e| e.size.is_none());
        let mut sort = seg_track(t);
        for (size, title) in [(false, "最近删除"), (true, "大小优先")] {
            sort = sort.child(seg_item(
                format!("bin-sort-{size}"),
                title,
                bin.by_size == size,
                t,
                cx,
                move |a, _| a.recycle.sort(size),
            ));
        }
        body = body
            .child(
                row()
                    .justify_between()
                    .child(note(
                        format!(
                            "{} 项 · {}{}",
                            format_count(bin.entries.len() as u64),
                            if partial { "已知大小 " } else { "" },
                            format_bytes(total)
                        ),
                        t,
                    ))
                    .child(sort),
            )
            .child(note(
                "显示所有磁盘的回收站内容，包括在其他应用中删除的项目。",
                t,
            ));

        let locked = self.cleanup_busy || self.active_scan.is_some();
        if self.active_scan.is_some() {
            body = body.child(note("扫描完成后可以还原或彻底删除。", t));
        }

        let epoch = bin.epoch;
        let selectable_count = self.recycle_selectable_ids().len();
        let all_selected = self.recycle_all_selected();
        let (sel_count, sel_bytes, sel_partial) = bin.selected_summary();
        let deletable_count = bin
            .entries
            .iter()
            .filter(|e| bin.is_selected(&e.id) && !self.recycle_protected(e, true))
            .count();

        let mut select_bar_left = row().flex_wrap().gap(px(6.));
        if selectable_count > 0 && !locked {
            let select_all_label = if all_selected {
                format!("☑ 取消全选 ({selectable_count})")
            } else {
                format!("☐ 全选 ({selectable_count})")
            };
            select_bar_left = select_bar_left.child(if all_selected {
                soft_selected_pill("bin-select-all", select_all_label, t, cx, move |a, _| {
                    a.toggle_recycle_select_all(epoch)
                })
            } else {
                btn("bin-select-all", select_all_label, t, cx, move |a, _| {
                    a.toggle_recycle_select_all(epoch)
                })
            });
        }
        if sel_count > 0 {
            select_bar_left = select_bar_left
                .when(!locked, |r| {
                    r.child(ghost("bin-clear-sel", "清空选择", t, cx, |a, _| {
                        a.recycle.clear_selection()
                    }))
                })
                .child(
                    label(
                        format!(
                            "已选 {sel_count} 项 · {}{}",
                            if sel_partial { "已知大小 " } else { "" },
                            format_bytes(sel_bytes)
                        ),
                        t,
                    )
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.accent),
                );
        } else if selectable_count > 0 {
            select_bar_left =
                select_bar_left.child(note("勾选项目或全选后，可批量还原或彻底删除。", t));
        }

        let mut select_bar_right = row().gap(px(6.));
        if !locked && sel_count > 0 {
            select_bar_right = select_bar_right.child(primary(
                btn(
                    "restore-bin-selected",
                    format!("还原已选 ({sel_count})…"),
                    t,
                    cx,
                    move |a, _| a.review_selected_recycle(epoch, false),
                ),
                t,
            ));
            if deletable_count > 0 {
                select_bar_right = select_bar_right.child(
                    btn(
                        "purge-bin-selected",
                        format!("🗑️ 彻底删除已选 ({deletable_count})…"),
                        t,
                        cx,
                        move |a, _| a.review_selected_recycle(epoch, true),
                    )
                    .bg(t.danger_soft)
                    .border_color(t.danger.opacity(0.28))
                    .text_color(t.danger)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .hover(move |s| s.bg(t.danger).text_color(gpui::rgb(0xffffff)))
                    .active(|s| s.opacity(0.84)),
                );
            } else {
                select_bar_right = select_bar_right
                    .child(note("所选路径已忽略，不可彻底删除", t).text_color(t.warning));
            }
        }

        if selectable_count > 0 || sel_count > 0 {
            body = body.child(
                card(t)
                    .p(px(10.))
                    .gap(px(8.))
                    .child(
                        row()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(select_bar_left)
                            .child(select_bar_right),
                    )
                    .child(pixel_horizon(t)),
            );
        }

        let mut list = group_list(t);
        let dark = t.mode == ThemeMode::Dark;
        for (idx, e) in bin.entries.iter().enumerate().take(bin.limit) {
            let selectable = !self.recycle_protected(e, false);
            let is_sel = selectable && bin.is_selected(&e.id);
            let row_id = e.id.clone();
            let hover_bg = if is_sel {
                t.accent.opacity(if dark { 0.14 } else { 0.085 })
            } else {
                t.text.opacity(if dark { 0.045 } else { 0.025 })
            };

            let mut actions = row().gap(px(5.));
            if !selectable {
                actions = actions.child(note(
                    if e.original_path.is_empty() {
                        "原位置未知"
                    } else {
                        "路径已保护"
                    },
                    t,
                ));
            } else if !locked {
                actions = actions.child(primary(
                    btn(
                        format!("restore-bin-{idx}"),
                        "还原…",
                        t,
                        cx,
                        move |a, _| a.review_recycle(idx, epoch, false),
                    ),
                    t,
                ));
                if !self.recycle_protected(e, true) {
                    actions = actions.child(
                        btn(
                            format!("purge-bin-{idx}"),
                            "彻底删除…",
                            t,
                            cx,
                            move |a, _| a.review_recycle(idx, epoch, true),
                        )
                        .bg(t.danger_soft)
                        .text_color(t.danger),
                    );
                }
            }
            let deleted = e
                .deleted_secs
                .map(super::inspector::age)
                .unwrap_or_else(|| "时间未知".into());

            let mut title_row = row().flex_nowrap().gap(px(8.));
            if selectable && !locked {
                let toggle_id = row_id.clone();
                title_row = title_row.child(if is_sel {
                    soft_selected_pill(
                        format!("bin-check-{idx}"),
                        "☑ 已选",
                        t,
                        cx,
                        move |a, _| a.toggle_recycle_select(toggle_id.clone(), epoch),
                    )
                } else {
                    btn(format!("bin-check-{idx}"), "☐", t, cx, move |a, _| {
                        a.toggle_recycle_select(toggle_id.clone(), epoch)
                    })
                });
            }
            title_row = title_row
                .child(
                    heading(e.name.clone(), t)
                        .flex_1()
                        .truncate()
                        .text_ellipsis_middle(),
                )
                .child(
                    label(
                        e.size
                            .map(format_bytes)
                            .unwrap_or_else(|| "大小未知".into()),
                        t,
                    )
                    .flex_shrink_0(),
                );

            list = list.child(
                column()
                    .id(SharedString::from(format!("bin-row-{idx}")))
                    .relative()
                    .px(px(12.))
                    .py(px(9.))
                    .gap(px(4.))
                    .bg(if is_sel { t.sel_row_bg } else { gpui::rgba(0) })
                    .hover(move |s| s.bg(hover_bg))
                    .when(idx > 0, |el| el.border_t_1().border_color(t.border))
                    .when(is_sel, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(7.))
                                .bottom(px(7.))
                                .w(px(2.))
                                .rounded_r(px(2.))
                                .bg(t.accent.opacity(0.45)),
                        )
                    })
                    .child(title_row)
                    .child(
                        label(e.original_path.clone(), t)
                            .text_ellipsis_middle()
                            .id(SharedString::from(format!("bin-path-{idx}")))
                            .tooltip(tooltip(e.original_path.clone(), t)),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(note(format!("删除于 {deleted}"), t))
                            .child(actions),
                    ),
            );
        }
        body.child(list).when(bin.entries.len() > bin.limit, |el| {
            el.child(btn("bin-more", "显示更多", t, cx, |a, _| {
                a.recycle.limit += 40
            }))
        })
    }
}
