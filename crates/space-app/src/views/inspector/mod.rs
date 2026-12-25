mod history;
mod report;
mod selection;

use super::*;
use space_ai::quota::format_tokens;
use space_core::model::now_unix_secs;

pub(super) fn no_quick_reason(r: &crate::app::assistant::Report, manual: usize) -> &'static str {
    use space_ai::client::SuggestionStatus::*;
    match r.suggestion_status {
        Invalid => "模型返回的清单格式不完整，无法核验。",
        Missing => "模型只返回了文字分析，没有可核验的清单。",
        Empty => "模型没有列出清理候选。",
        _ if manual > 0 => "建议需要人工核实，未计入低风险容量。",
        _ if r.unmatched > 0 && r.hits.is_empty() => {
            "模型给出的路径与发送的扫描摘要不一致，已跳过。"
        }
        _ if r.blocked > 0 && r.hits.is_empty() => "建议涉及受保护路径，已拦截。",
        _ if !r.hits.is_empty() => "建议未通过范围、保留条件或本地安全规则核验。",
        _ => "本次分析没有可直接核验的低风险建议。",
    }
}

pub(in crate::views) fn age(time: i64) -> String {
    if time <= 0 {
        return "未知时间".into();
    }
    let secs = (now_unix_secs() - time).max(0);
    match secs {
        0..60 => "刚刚".into(),
        60..3600 => format!("{} 分钟前", secs / 60),
        3600..86400 => format!("{} 小时前", secs / 3600),
        _ => format!("{} 天前", secs / 86400),
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;
    use crate::app::assistant::Report;
    use space_ai::client::SuggestionStatus;

    #[test]
    fn no_candidates_and_failed_path_verification_have_distinct_messages() {
        let mut report = Report::default();
        report.suggestion_status = SuggestionStatus::Empty;
        assert!(no_quick_reason(&report, 0).contains("没有列出"));
        report.suggestion_status = SuggestionStatus::Provided;
        report.unmatched = 1;
        assert!(no_quick_reason(&report, 0).contains("路径"));
        assert!(no_quick_reason(&report, 1).contains("人工核实"));
    }
}

impl SpaceCleanerApp {
    pub(crate) fn render_inspector(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.assistant;
        let local = self.insights.dialogue.open;
        let mut panel = column()
            .flex_none()
            .w(px(self.inspector_width))
            .h_full()
            .gap(px(0.))
            .bg(t.sidebar_bg);
        let title = if self.ai_progress.is_some() {
            "✦ 分析中"
        } else if self.inspector_width < 290. && self.analysis_target.is_some() {
            "✦ AI"
        } else {
            "✦ AI 助手"
        };
        let ai_active =
            !local && !state.history_open && (self.show_result || self.analysis_target.is_none());
        let mut seg = seg_track(t).flex_1().child(
            seg_item("assistant-tab", title, ai_active, t, cx, |a, _| {
                a.insights.dialogue.open = false;
                a.assistant.history_open = false;
                a.show_result = a.analysis_target.is_some();
            })
            .flex_1()
            .px(px(5.))
            .text_center(),
        );
        if self.ai_progress.is_none() {
            seg = seg.child(
                seg_item(
                    "local-tab",
                    "规划",
                    local && !state.history_open,
                    t,
                    cx,
                    |a, _| a.show_local_plan(),
                )
                .flex_1()
                .px(px(5.))
                .text_center(),
            );
        }
        if self.analysis_target.is_some() {
            seg = seg.child(
                seg_item(
                    "details",
                    "选中项",
                    !local && !self.show_result && !state.history_open,
                    t,
                    cx,
                    |a, _| {
                        a.insights.dialogue.open = false;
                        a.assistant.history_open = false;
                        a.show_result = false;
                    },
                )
                .flex_1()
                .px(px(5.))
                .text_center(),
            );
        }
        let tabs = row()
            .flex_nowrap()
            .px(px(12.))
            .pt(px(10.))
            .pb(px(6.))
            .gap(px(6.))
            .child(seg)
            .child(
                ghost("history", "历史", t, cx, |a, _| {
                    a.assistant.history_open = !a.assistant.history_open
                })
                .px(px(6.))
                .when(state.history_open, |el| {
                    el.bg(t.accent_soft).text_color(t.accent)
                }),
            );
        panel = panel.child(tabs);
        let pinned = self.show_result && self.analysis_target.is_some();
        let mut pane = scroll(if state.history_open {
            "report-log".into()
        } else if local {
            format!("dialogue-{}", self.insights.dialogue.revision)
        } else if pinned {
            format!("analysis-{}", self.analysis_id)
        } else {
            format!("details-{:?}", self.selected_node)
        })
        .pt(px(2.))
        .gap(px(t.spacing + 4.));
        if state.history_open {
            pane = self.render_history_list(pane, t, cx);
        } else if local && self.active_scan.is_none() {
            pane = pane.child(self.dialogue_view(t, cx));
        } else if pinned {
            pane = pane.child(self.report_view(t, cx));
        } else if let Some(scan) = &self.active_scan {
            pane = pane
                .child(heading("扫描中", t))
                .child(note(scan.target.display().to_string(), t))
                .child(btn("stop-side", "停止扫描", t, cx, |a, _| {
                    a.cancel_scan()
                }));
        } else if self.tree.is_some() {
            pane = pane.child(self.selection_view(t, cx));
        } else {
            pane = pane.child(heading("先选一个磁盘或文件夹", t)).child(note(
                "扫描在本机完成。你可以先看本地建议，再让 AI 解释空间占用，或按目标容量制定方案。",
                t,
            ));
            if !self.configured() {
                pane = pane.child(primary(
                    btn("setup", "配置 AI 服务", t, cx, |a, _| a.open_settings()),
                    t,
                ));
            }
        }
        panel = panel.child(pane);
        let can_ask = !state.history_open
            && self.ai_progress.is_none()
            && self.active_scan.is_none()
            && (self.tree.is_some() || local)
            && (!pinned
                || self
                    .analysis_target
                    .as_ref()
                    .is_some_and(|p| p.node.is_some()));
        let mut footer = column()
            .p(px(t.spacing + 3.))
            .gap(px(4.))
            .border_t_1()
            .border_color(t.border);
        if can_ask && (!pinned || state.preview.is_none()) {
            footer = footer.child(
                row()
                    .flex_nowrap()
                    .gap(px(3.))
                    .child(self.field(
                        ActiveField::Question,
                        if local && self.insights.plan.is_none() {
                            "帮我腾出 10 GB…"
                        } else if local {
                            "改成 5 GB，保留最近 7 天…"
                        } else if pinned {
                            "追问此报告…"
                        } else {
                            "提问或说：腾出 10 GB…"
                        },
                        t,
                        cx,
                    ))
                    .when(!local, |r| {
                        r.child(ghost("preview", "预览", t, cx, |a, _| a.ask(true)).px(px(6.)))
                    })
                    .child(
                        primary(
                            btn(
                                "send",
                                if local { "提交" } else { "↑" },
                                t,
                                cx,
                                |a, _| a.ask(false),
                            ),
                            t,
                        )
                        .tooltip(tooltip(
                            if local {
                                "本地重算 · Enter"
                            } else {
                                "发送 · Enter"
                            }
                            .into(),
                            t,
                        )),
                    ),
            );
        }
        if local && !state.history_open {
            return panel
                .child(footer.child(note("本地规划 · 不发送给模型 · Enter 更新", t)))
                .into_any_element();
        }
        let p = &self.persisted.provider;
        let snap = self.quota.snapshot();
        let health_color = t.quota_health_color(snap.remaining_ratio);
        let mut pill_parts = vec![snap.format_session_tokens()];
        if let Some(hit) = snap.cache_hit_percent {
            pill_parts.push(format!("缓存 {:.0}%", hit));
        } else if !snap.is_unlimited {
            pill_parts.push(format!("余 {}", snap.format_remaining()));
        }
        let mut tip_lines = vec![
            format!("{} · {}（{}）", p.name, p.model, p.reasoning_effort.label()),
            format!(
                "本次 {} 次请求 · {}",
                snap.session_requests,
                snap.format_session_tokens()
            ),
        ];
        if let Some(hit) = snap.cache_hit_percent {
            tip_lines.push(format!(
                "缓存命中 {:.1}%（读取 {}）",
                hit,
                format_tokens(snap.session_cache_read_tokens)
            ));
        }
        if let Some(tps) = snap.avg_decode_tps {
            tip_lines.push(format!("平均生成速度 {:.1} tok/s", tps));
        }
        if !snap.is_unlimited {
            tip_lines.push(format!(
                "{}：{}",
                snap.source_label,
                snap.format_remaining()
            ));
        }
        tip_lines.push("点击查看 AI 用量统计与额度明细".into());

        footer = footer.child(
            row()
                .flex_nowrap()
                .gap(px(2.))
                .child(
                    ghost("model", p.model.clone() + " ▾", t, cx, |a, _| {
                        a.open_settings();
                        a.show_model_picker = true;
                    })
                    .flex_1()
                    .px(px(4.))
                    .text_ellipsis_middle()
                    .tooltip(tooltip(format!("{} · {}", p.name, p.model), t)),
                )
                .child(
                    ghost(
                        "effort",
                        format!("{} ▾", p.reasoning_effort.label()),
                        t,
                        cx,
                        |a, _| a.open_settings(),
                    )
                    .px(px(5.)),
                )
                .child(
                    link_btn("cost", pill_parts.join(" · "), t, cx, |a, _| {
                        a.settings_feedback = None;
                        a.show_quota = true;
                    })
                    .px(px(5.))
                    .when(!snap.is_unlimited, |el| el.text_color(health_color))
                    .tooltip(tooltip(tip_lines.join("\n"), t)),
                ),
        );
        panel.child(footer).into_any_element()
    }
}
