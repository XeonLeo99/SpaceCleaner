use super::*;

impl SpaceCleanerApp {
    pub(super) fn recycle_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let bin = &self.recycle;
        let mut body = column().gap(px(10.));
        let mut tools = row().justify_between().child(heading("Windows 回收站", t));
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
        let mut list = group_list(t);
        let epoch = bin.epoch;
        for (idx, e) in bin.entries.iter().enumerate().take(bin.limit) {
            let mut actions = row().gap(px(5.));
            if self.recycle_protected(e, false) {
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
            list = list.child(
                column()
                    .px(px(11.))
                    .py(px(9.))
                    .gap(px(4.))
                    .when(idx > 0, |el| el.border_t_1().border_color(t.border))
                    .child(
                        row()
                            .flex_nowrap()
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
                            ),
                    )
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
