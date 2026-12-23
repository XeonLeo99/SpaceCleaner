use super::*;
use space_ai::quota::format_tokens;

impl SpaceCleanerApp {
    pub(crate) fn render_inspector(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let mut panel = column()
            .flex_none()
            .w(px(self.inspector_width))
            .h_full()
            .gap(px(0.))
            .bg(t.sidebar_bg);
        if let Some(target) = &self.analysis_target {
            let status = if self.ai_progress.is_some() {
                "AI 分析中"
            } else if self.ai_last_meta.is_some() {
                "AI 分析结果"
            } else {
                "AI 分析失败"
            };
            let tabs = row()
                .flex_nowrap()
                .gap(px(3.))
                .p(px(3.))
                .rounded(px(9.))
                .bg(t.card_muted)
                .child(
                    btn("details", "选中项详情", t, cx, |a, _| {
                        a.show_result = false
                    })
                    .flex_1()
                    .text_center()
                    .when(!self.show_result, |el| {
                        el.bg(t.card_bg).text_color(t.accent)
                    }),
                )
                .child(
                    btn("view-analysis", status, t, cx, |a, _| a.show_result = true)
                        .flex_1()
                        .text_center()
                        .tooltip(tooltip(target.path.display().to_string(), t))
                        .when(self.show_result, |el| el.bg(t.card_bg).text_color(t.accent)),
                );
            panel = panel.child(column().px(px(12.)).pt(px(10.)).child(tabs));
        }
        panel.child(self.inspector_body(t, cx)).into_any_element()
    }

    fn inspector_body(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let mut pane = if self.show_result {
            scroll(format!("analysis-scroll-{}", self.analysis_id))
        } else {
            scroll("selection-scroll")
        };
        let provider = &self.persisted.provider;
        let model = card(t)
            .child(
                btn("choose-model", provider.model.clone(), t, cx, |a, _| {
                    a.open_settings();
                    a.show_model_picker = true;
                })
                .text_ellipsis_middle()
                .tooltip(tooltip(
                    format!("{} · {}", provider.name, provider.model),
                    t,
                )),
            )
            .child(label(provider.name.clone(), t))
            .child(
                row()
                    .justify_between()
                    .child(
                        label(format!("思考：{}", provider.reasoning_effort.label()), t)
                            .flex_shrink_0(),
                    )
                    .when_some(
                        self.ai_preview_tokens
                            .filter(|_| !self.show_result && self.active_scan.is_none()),
                        |el, tokens| {
                            el.child(
                                label(format!("目录摘要 {}", format_tokens(tokens)), t)
                                    .flex_shrink_0(),
                            )
                        },
                    ),
            )
            .child(btn("usage", "查看用量与额度", t, cx, |a, _| {
                a.settings_feedback = None;
                a.show_quota = true;
            }));
        if !self.show_result
            && let Some(scan) = &self.active_scan
        {
            return pane
                .child(heading("正在扫描", t))
                .child(note(scan.target.display().to_string(), t))
                .child(btn("stop-scan-side", "停止扫描", t, cx, |a, _| {
                    a.cancel_scan()
                }))
                .child(model)
                .into_any_element();
        }
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return pane
                .child(heading("空间助手", t))
                .child(note(
                    "扫描后可查看文件详情和本地清理建议。配置 AI 后可进一步分析。",
                    t,
                ))
                .child(model)
                .into_any_element();
        };
        if self.show_result
            && let Some(target) = &self.analysis_target
        {
            let single = target.single;
            let current_node = target.node.filter(|_| self.active_scan.is_none());
            let mut scope = card(t)
                .child(label(
                    if target.node.is_none() {
                        "上次扫描 · 只读"
                    } else {
                        "分析对象"
                    },
                    t,
                ))
                .child(note(target.path.display().to_string(), t));
            if let Some(id) = current_node {
                scope = scope.child(
                    row()
                        .child(btn("result-open", "定位", t, cx, move |a, _| {
                            a.ctx_open_folder(id)
                        }))
                        .child(btn("result-copy", "复制路径", t, cx, move |a, cx| {
                            a.ctx_copy_path(id, cx)
                        })),
                );
            }
            pane = pane.child(scope);
            if let Some(p) = &self.ai_progress {
                pane = pane.child(
                    card(t)
                        .child(heading(
                            format!("分析中 · {:.1}s", p.started.elapsed().as_secs_f32()),
                            t,
                        ))
                        .child(note(p.detail.clone(), t))
                        .child(btn("cancel-analysis", "停止等待", t, cx, |a, _| {
                            a.invalidate_analysis();
                            a.set_notice("已停止等待，已发出的请求仍可能计费");
                        })),
                );
            } else if let Some(reply) = &self.ai_reply_text {
                pane = pane.child(card(t).child(render_markdown(
                    reply,
                    t,
                    self.inspector_width - 48.,
                )));
                if self.ai_last_meta.is_some() && current_node.is_some() {
                    let quick: Vec<_> = self
                        .cleanup_items
                        .iter()
                        .enumerate()
                        .filter(|(_, i)| self.ai_matches.contains(&i.path))
                        .collect();
                    let total = quick.iter().map(|(_, i)| i.bytes).sum();
                    pane = pane.child(heading(
                        if quick.is_empty() {
                            "没有通过本地核验的低风险项".to_string()
                        } else {
                            format!("低风险建议 · {} 项 · {}", quick.len(), format_bytes(total))
                        },
                        t,
                    ));
                    if quick.len() > 1 {
                        pane = pane.child(btn(
                            "manage-low",
                            "批量检查本次低风险项 →",
                            t,
                            cx,
                            |a, _| {
                                a.ai_only = true;
                                a.low_only = true;
                                a.center(CleanupPage::Suggestions);
                            },
                        ));
                    }
                    for (idx, item) in quick {
                        pane = pane.child(
                            card(t)
                                .child(heading(item.title.clone(), t))
                                .child(note(item.path.clone(), t))
                                .child(note(item.side_effect.clone(), t))
                                .child(label(
                                    format!(
                                        "{} · {}",
                                        format_bytes(item.bytes),
                                        super::cleanup::action_label(item.action)
                                    ),
                                    t,
                                ))
                                .child(
                                    row()
                                        .child(btn(
                                            format!("ai-add-{idx}"),
                                            if item.selected {
                                                "移出待清理"
                                            } else {
                                                "加入待清理"
                                            },
                                            t,
                                            cx,
                                            move |a, _| a.toggle_pending(idx),
                                        ))
                                        .child(primary(
                                            btn(
                                                format!("ai-review-{idx}"),
                                                "查看并清理",
                                                t,
                                                cx,
                                                move |a, _| a.review(Some(idx)),
                                            ),
                                            t,
                                        )),
                                ),
                        );
                    }
                    if !self.ai_manual.is_empty() {
                        pane = pane.child(heading("需核实 · 仅供参考", t)).children(
                            self.ai_manual
                                .iter()
                                .map(|s| card(t).child(note(s.clone(), t))),
                        );
                    }
                    if self.ai_blocked_redlines > 0 {
                        pane = pane.child(note(
                            format!("已拦截 {} 条受保护路径建议", self.ai_blocked_redlines),
                            t,
                        ));
                    }
                    pane = pane.child(btn(
                        "manage-results",
                        "查看待清理 →",
                        t,
                        cx,
                        |a, _| a.center(CleanupPage::Pending),
                    ));
                }
                pane = pane
                    .when_some(current_node, |el, id| {
                        el.child(btn("retry", "重新分析", t, cx, move |a, _| {
                            a.analyze(id, single)
                        }))
                    })
                    .when_some(self.ai_last_meta.clone(), |el, m| el.child(note(m, t)));
            }
        } else {
            let id = self.selected_node.unwrap_or(self.view_root);
            let n = &tree.nodes[id as usize];
            let path = tree.path_of(id);
            let size = vals.size[id as usize];
            if !n.is_pseudo() {
                let mut detail = card(t)
                    .child(label(
                        if id == tree.root {
                            "扫描范围"
                        } else {
                            "当前选中"
                        },
                        t,
                    ))
                    .child(
                        heading(n.name.to_string(), t)
                            .truncate()
                            .text_ellipsis_middle(),
                    )
                    .child(
                        heading(format_bytes(size), t)
                            .text_lg()
                            .text_color(t.accent),
                    )
                    .child(note(path.display().to_string(), t));
                if n.is_dir() {
                    detail = detail.child(label(
                        format!("{} 个文件", format_count(vals.files[id as usize])),
                        t,
                    ));
                }
                if id != self.view_root && path.starts_with(tree.path_of(self.view_root)) {
                    detail = detail.child(note(
                        format!(
                            "占当前目录 {:.1}%",
                            size as f64 * 100. / vals.size[self.view_root as usize].max(1) as f64
                        ),
                        t,
                    ));
                }
                detail = detail.child(
                    row()
                        .child(btn("inspect-open", "定位", t, cx, move |a, _| {
                            a.ctx_open_folder(id)
                        }))
                        .child(btn("inspect-copy", "复制路径", t, cx, move |a, cx| {
                            a.ctx_copy_path(id, cx)
                        }))
                        .child(btn("inspect-props", "属性", t, cx, move |a, _| {
                            a.ctx_show_properties(id)
                        })),
                );
                if let Some(rule) = classify_path(&path) {
                    detail = detail
                        .child(row().child(badge(rule.tier, t)).child(note(rule.title, t)))
                        .child(note(rule.side_effect, t));
                }
                if id != tree.root
                    && check_hard_redline(&path).is_none()
                    && (!n.is_dir() || classify_path(&path).is_some())
                {
                    detail = detail.child(self.queue_button(id, &path, t, cx));
                }
                pane = pane.child(detail);
            } else {
                pane = pane.child(note("无法访问的空间不属于可操作文件。", t));
            }
            if id == tree.root {
                let low = self
                    .cleanup_items
                    .iter()
                    .filter(|i| i.tier == RiskTier::Tier0Safe);
                let bytes = low.clone().map(|i| i.bytes).sum();
                pane = pane.child(
                    card(t)
                        .child(heading("本地分析", t))
                        .child(note(
                            format!("低风险 {} 项 · {}", low.count(), format_bytes(bytes)),
                            t,
                        ))
                        .child(btn(
                            "show-local",
                            "查看清理建议 →",
                            t,
                            cx,
                            |a, _| {
                                a.ai_only = false;
                                a.low_only = false;
                                a.center(CleanupPage::Suggestions);
                            },
                        )),
                );
            }
            let mut ai = card(t).child(heading("AI 空间助手", t));
            if self.saved_key.is_empty() {
                ai = ai.child(btn("configure-ai", "配置 AI 服务", t, cx, |a, _| {
                    a.open_settings()
                }));
            } else if self.ai_progress.is_none() {
                if !n.is_pseudo() && id != tree.root {
                    ai = ai.child(primary(
                        btn(
                            "selected-ai",
                            format!("分析选中项 · {}", n.name),
                            t,
                            cx,
                            move |a, _| a.analyze(id, true),
                        ),
                        t,
                    ));
                }
                if id != self.view_root || id == tree.root {
                    ai = ai.child(
                        btn(
                            "scope-ai",
                            format!("诊断当前范围 · {}", self.current_diagnose_scope_label()),
                            t,
                            cx,
                            |a, _| a.analyze(a.view_root, false),
                        )
                        .text_color(t.accent),
                    );
                }
                if self.view_root != tree.root {
                    let root = tree.root;
                    ai = ai.child(btn(
                        "root-ai",
                        format!("诊断扫描根目录 · {}", tree.root_path.display()),
                        t,
                        cx,
                        move |a, _| a.analyze(root, false),
                    ));
                }
            }
            if self.ai_progress.is_none() {
                pane = pane.child(ai);
            }
        }
        pane.child(model).into_any_element()
    }
}
