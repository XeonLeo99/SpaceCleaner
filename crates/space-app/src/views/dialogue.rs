use super::*;

impl SpaceCleanerApp {
    pub(super) fn plan_memory(&self, prefix: &str, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let saved = self.persisted.prefs.planning.is_some();
        row()
            .child(
                btn(
                    format!("{prefix}-remember"),
                    if saved {
                        "更新默认偏好"
                    } else {
                        "记住偏好"
                    },
                    t,
                    cx,
                    |a, _| a.remember_plan(true),
                )
                .tooltip(tooltip(
                    "只保存容量、策略和保留条件。不会保存原话、文件选择或执行授权。".into(),
                    t,
                )),
            )
            .when(saved, |r| {
                r.child(btn(
                    format!("{prefix}-forget"),
                    "忘记偏好",
                    t,
                    cx,
                    |a, _| a.remember_plan(false),
                ))
            })
    }

    pub(super) fn dialogue_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let state = &self.insights;
        let chat = &state.dialogue;
        let mut pane = column().child(
            row()
                .justify_between()
                .child(heading("空间管理助手", t))
                .child(label("本地 · 0 Token", t).text_color(t.success)),
        );
        if let Some(query) = self.trends.query {
            return pane.child(self.local_trend_answer(query, t, cx)).child(btn(
                "back-to-planning",
                "返回规划",
                t,
                cx,
                |a, _| a.show_local_plan(),
            ));
        }
        if let Some(error) = &chat.error {
            pane = pane.child(note(error.clone(), t).text_color(t.warning));
            if let Some((path, _)) = &chat.scan {
                return pane.child(primary(
                    btn(
                        "plan-scan",
                        format!("扫描 {} 并规划", path.display()),
                        t,
                        cx,
                        |a, _| a.plan_scan(),
                    ),
                    t,
                ));
            }
            if state.plan.is_some() {
                return pane.child(btn("plan-dismiss", "返回上一版", t, cx, |a, _| {
                    a.insights.dialogue.error = None
                }));
            }
        }
        let Some(tree) = &self.tree else {
            pane = pane.child(note(
                "选择磁盘，或输入「C 盘腾出 10 GB，别动微信」。扫描完成后直接生成方案。",
                t,
            ));
            for drive in &self.drives {
                let letter = drive.letter;
                let q = format!("{letter} 盘帮我腾出 {} GB", state.goal);
                pane = pane.child(btn(
                    format!("start-plan-{letter}"),
                    format!("{letter}: · 可用 {}", format_bytes(drive.avail)),
                    t,
                    cx,
                    move |a, _| {
                        a.local_message(&q, true);
                    },
                ));
            }
            return pane;
        };
        let scope = state
            .plan
            .as_ref()
            .map(|p| p.root)
            .or(chat.scope)
            .unwrap_or(self.view_root);
        let path = tree.path_of(scope).display().to_string();
        pane = pane.child(
            label(format!("规划范围 · {path}"), t)
                .text_ellipsis_middle()
                .id("chat-root")
                .tooltip(tooltip(path, t)),
        );
        if self.scans.restored {
            pane = pane.child(note("缓存结果，清理前请按 F5 刷新复核。", t).text_color(t.warning));
        }
        let kept = state.retained();
        if !kept.is_empty() {
            pane = pane.child(note(format!("保留：{}", kept.join("、")), t).text_color(t.accent));
        }
        let Some(plan) = &state.plan else {
            pane = pane.child(note(
                "告诉我需要多少空间，哪些软件不能动。可以随时修改条件，文件由你逐项选择。",
                t,
            ));
            for (i, question) in [
                format!("帮我腾出 {} GB", state.goal),
                "腾出 20 GB，保留开发环境".into(),
                "腾出 5 GB，只考虑低风险".into(),
            ]
            .into_iter()
            .enumerate()
            {
                pane = pane.child(
                    btn(
                        format!("local-prompt-{i}"),
                        question.clone(),
                        t,
                        cx,
                        move |a, _| {
                            a.local_message(&question, true);
                        },
                    )
                    .text_color(t.accent),
                );
            }
            if self.persisted.prefs.planning.is_some() {
                pane = pane.child(btn(
                    "chat-forget-empty",
                    "忘记已保存的偏好",
                    t,
                    cx,
                    |a, _| a.remember_plan(false),
                ));
            }
            return pane.child(self.local_questions(t, cx)).child(btn(
                "form-plan",
                "手动设置条件 →",
                t,
                cx,
                |a, _| a.center(CleanupPage::Plan),
            ));
        };
        let p = &plan.result;
        if !plan.request.is_empty() {
            pane = pane.child(
                card(t)
                    .bg(t.accent_soft)
                    .child(note(plan.request.clone(), t).text_color(t.text)),
            );
        }
        pane = pane.child(
            card(t)
                .child(
                    row()
                        .justify_between()
                        .child(heading(
                            format!("目标 {}", format_bytes(plan.policy.goal)),
                            t,
                        ))
                        .child(label(
                            format!(
                                "{} · {} 项",
                                ["保守", "均衡", "深度"][plan.policy.strategy],
                                p.indices.len()
                            ),
                            t,
                        )),
                )
                .child(
                    heading(format!("预计可腾出 {}", format_bytes(p.immediate)), t)
                        .text_color(t.success),
                )
                .child(meter(
                    p.immediate as f32 / plan.policy.goal.max(1) as f32,
                    t.accent,
                    t,
                ))
                .child(note(
                    format!(
                        "回收站 {} · 跨盘转存 {}",
                        format_bytes(p.recyclable),
                        format_bytes(p.backup)
                    ),
                    t,
                ))
                .child(note(
                    if p.shortfall == 0 {
                        "预计达到目标，实际以执行后测量为准。".into()
                    } else {
                        format!("不计回收站和备份，还差 {}。", format_bytes(p.shortfall))
                    },
                    t,
                )),
        );
        if chat.retired > 0 {
            pane = pane.child(
                note(
                    format!("已取消勾选 {} 个与保留条件冲突的项目。", chat.retired),
                    t,
                )
                .text_color(t.warning),
            );
        }
        if p.indices.is_empty() {
            let root = plan.root;
            pane = pane
                .child(note(
                    if chat.alternate {
                        "没有其他符合条件的项目。可以撤销本轮修改或调整目标。"
                    } else {
                        "未找到符合当前策略的整项建议。可另查单文件、缓存子项及重复线索。"
                    },
                    t,
                ))
                .child(btn(
                    "chat-find-files",
                    "继续本地诊断 →",
                    t,
                    cx,
                    move |a, _| a.inspect_local(root),
                ));
        }
        let mut controls = row().child(btn("full-plan", "完整方案", t, cx, |a, _| {
            a.plan_details()
        }));
        if !p.indices.is_empty() {
            controls = controls
                .child(btn("alternative", "换一版", t, cx, |a, _| {
                    a.local_message("换个方案", true);
                }))
                .child(
                    btn("chat-explain", "✦ AI 解读", t, cx, |a, _| {
                        a.explain_plan()
                    })
                    .text_color(t.accent),
                );
        }
        if chat.undo.is_some() {
            controls = controls.child(btn("plan-undo", "撤销修改", t, cx, |a, _| {
                a.undo_plan_edit()
            }));
        }
        pane = pane.child(controls.child(self.plan_memory("chat", t, cx)));
        for &index in p.indices.iter().take(5) {
            pane = pane.child(self.suggestion_row(index, false, t, cx));
        }
        let selected = self.cleanup_items.iter().filter(|c| c.selected).count();
        if selected > 0 {
            pane = pane.child(primary(
                btn(
                    "chat-pending",
                    format!("核对全部待清理 · {selected} 项 →"),
                    t,
                    cx,
                    |a, _| a.center(CleanupPage::Pending),
                ),
                t,
            ));
        }
        pane = pane.child(note(
            "继续说「改成 5 GB」「AI 模型也别动」或「恢复默认」。",
            t,
        ));
        pane = pane.child(self.local_questions(t, cx));
        if chat.turns.len() > 1 {
            pane = pane.child(heading("之前的调整", t));
            for (text, summary) in chat.turns.iter().rev().skip(1) {
                pane = pane.child(note(format!("{text} · {summary}"), t));
            }
        }
        pane
    }
    pub(super) fn local_questions(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        row().children(
            ["近7天哪些目录增长最多？", "近30天软件变化", "清理成效"]
                .into_iter()
                .enumerate()
                .map(|(i, q)| {
                    btn(format!("local-query-{i}"), q, t, cx, move |a, _| {
                        a.local_message(q, true);
                    })
                    .text_color(t.accent)
                    .px(px(5.))
                }),
        )
    }
}
