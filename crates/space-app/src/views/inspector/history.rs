use super::*;

impl SpaceCleanerApp {
    pub(super) fn render_history_list(
        &self,
        mut pane: Stateful<Div>,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let state = &self.assistant;
        pane = pane
            .gap(px(t.spacing + 3.))
            .child(note("最近 30 条 · 本机加密保存", t));
        if state.history.is_empty() {
            return pane.child(note("完成一次 AI 分析后可在这里找回报告。", t));
        }
        for (idx, r) in state.history.iter().enumerate() {
            let path_str = r.path.display().to_string();
            let short_name = r
                .path
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&path_str)
                .to_owned();
            let question = if r.is_audit || r.question.starts_with("请结合本地扫描与规则分类")
            {
                "✦ AI 深度清理体检".to_owned()
            } else {
                r.question.clone()
            };
            pane = pane.child(
                card(t)
                    .gap(px(t.spacing - 1.))
                    .p(px(t.spacing + 4.))
                    .border_color(t.border_strong)
                    .shadow(pill_shadow(t))
                    .child(
                        row()
                            .flex_nowrap()
                            .justify_between()
                            .child(
                                heading(short_name, t)
                                    .flex_1()
                                    .truncate()
                                    .text_color(t.text),
                            )
                            .child(
                                label(age(r.time), t)
                                    .flex_shrink_0()
                                    .text_color(t.text_tertiary),
                            ),
                    )
                    .child(
                        label(path_str.clone(), t)
                            .text_ellipsis_middle()
                            .text_color(t.text_tertiary)
                            .id(SharedString::from(format!("hist-path-{idx}")))
                            .tooltip(tooltip(path_str, t)),
                    )
                    .child(note(question, t).text_color(t.text_secondary))
                    .child(
                        row()
                            .flex_nowrap()
                            .justify_between()
                            .pt(px(2.))
                            .border_t_1()
                            .border_color(t.border)
                            .child(
                                label(r.meta.clone(), t)
                                    .flex_1()
                                    .text_color(t.text_tertiary),
                            )
                            .child(
                                row()
                                    .flex_nowrap()
                                    .gap(px(2.))
                                    .child(
                                        link_btn(
                                            format!("report-{idx}"),
                                            "查看报告 →",
                                            t,
                                            cx,
                                            move |a, _| a.open_report(idx),
                                        )
                                        .px(px(5.)),
                                    )
                                    .child(
                                        ghost(
                                            format!("delete-{idx}"),
                                            "删除",
                                            t,
                                            cx,
                                            move |a, _| {
                                                a.assistant.history.remove(idx);
                                                a.save_reports();
                                            },
                                        )
                                        .px(px(5.))
                                        .text_color(t.danger),
                                    ),
                            ),
                    ),
            );
        }
        pane
    }
}
