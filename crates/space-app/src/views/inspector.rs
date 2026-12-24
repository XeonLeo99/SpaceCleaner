use super::*;
use space_ai::quota::format_tokens;
use space_core::model::now_unix_secs;

fn no_quick_reason(r: &crate::app::assistant::Report, manual: usize) -> &'static str {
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

pub(super) fn age(time: i64) -> String {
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
        let mut tabs = row().flex_nowrap().p(px(t.spacing + 3.)).gap(px(3.)).child(
            btn("assistant-tab", title, t, cx, |a, _| {
                a.insights.dialogue.open = false;
                a.assistant.history_open = false;
                a.show_result = a.analysis_target.is_some();
            })
            .when(
                !local
                    && !state.history_open
                    && (self.show_result || self.analysis_target.is_none()),
                |el| el.bg(t.card_bg).text_color(t.accent),
            ),
        );
        if self.ai_progress.is_none() {
            tabs = tabs.child(
                btn("local-tab", "规划", t, cx, |a, _| a.show_local_plan())
                    .px(px(4.))
                    .when(local && !state.history_open, |b| {
                        b.bg(t.card_bg).text_color(t.accent)
                    }),
            );
        }
        if self.analysis_target.is_some() {
            tabs = tabs.child(
                btn("details", "选中项", t, cx, |a, _| {
                    a.insights.dialogue.open = false;
                    a.assistant.history_open = false;
                    a.show_result = false;
                })
                .px(px(4.))
                .when(!local && !self.show_result && !state.history_open, |el| {
                    el.bg(t.card_bg).text_color(t.accent)
                }),
            );
        }
        tabs = tabs.child(div().flex_1()).child(
            btn("history", "历史", t, cx, |a, _| {
                a.assistant.history_open = !a.assistant.history_open
            })
            .when(state.history_open, |el| {
                el.bg(t.card_bg).text_color(t.accent)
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
            pane = pane.child(note("最近 30 条 · 本机加密保存", t));
            if state.history.is_empty() {
                pane = pane.child(note("完成一次 AI 分析后可在这里找回报告。", t));
            }
            for (idx, r) in state.history.iter().enumerate() {
                let path = r.path.display().to_string();
                pane = pane.child(
                    column()
                        .gap(px(2.))
                        .pb(px(t.spacing))
                        .border_b_1()
                        .border_color(t.border)
                        .child(
                            row()
                                .flex_nowrap()
                                .child(
                                    btn(
                                        format!("report-{idx}"),
                                        path.clone(),
                                        t,
                                        cx,
                                        move |a, _| a.open_report(idx),
                                    )
                                    .text_color(t.accent)
                                    .flex_1()
                                    .text_ellipsis_middle()
                                    .tooltip(tooltip(path, t)),
                                )
                                .child(btn(
                                    format!("delete-{idx}"),
                                    "删除",
                                    t,
                                    cx,
                                    move |a, _| {
                                        a.assistant.history.remove(idx);
                                        a.save_reports();
                                    },
                                )),
                        )
                        .child(label(r.question.clone(), t))
                        .child(label(format!("{} · {}", age(r.time), r.meta), t)),
                );
            }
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
                        r.child(btn("preview", "预览", t, cx, |a, _| a.ask(true)))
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
        footer = footer.child(
            row()
                .flex_nowrap()
                .gap(px(2.))
                .child(
                    btn("model", p.model.clone() + " ▾", t, cx, |a, _| {
                        a.open_settings();
                        a.show_model_picker = true;
                    })
                    .flex_1()
                    .px(px(3.))
                    .text_ellipsis_middle()
                    .tooltip(tooltip(format!("{} · {}", p.name, p.model), t)),
                )
                .child(
                    btn(
                        "effort",
                        format!("{} ▾", p.reasoning_effort.label()),
                        t,
                        cx,
                        |a, _| a.open_settings(),
                    )
                    .px(px(4.)),
                )
                .child(
                    btn(
                        "cost",
                        self.quota.snapshot().format_session_tokens(),
                        t,
                        cx,
                        |a, _| {
                            a.settings_feedback = None;
                            a.show_quota = true;
                        },
                    )
                    .px(px(4.))
                    .text_color(t.accent)
                    .tooltip(tooltip("本次用量 · 查看费用与额度".into(), t)),
                ),
        );
        panel.child(footer).into_any_element()
    }

    fn selection_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let tree = self.tree.as_ref().unwrap();
        let vals = self.full_values.as_ref().unwrap();
        let id = self.selected_node.unwrap_or(self.view_root);
        let path = tree.path_of(id);
        let n = &tree.nodes[id as usize];
        let size = vals.size[id as usize];
        let root = id == tree.root;
        let mut body = column().gap(px(t.spacing + 3.));
        if n.is_pseudo() {
            return body.child(heading("未能归类的占用", t)).child(note(
                "包含无权读取的目录、系统保留空间和统计差异，无法直接清理。",
                t,
            ));
        }
        body = body
            .child(
                heading(
                    path.file_name().map_or(n.name().to_string(), |name| {
                        name.to_string_lossy().into_owned()
                    }),
                    t,
                )
                .truncate()
                .text_ellipsis_middle(),
            )
            .child(
                row()
                    .child(heading(format_bytes(size), t).text_lg())
                    .child(label(
                        format!("{} 个文件", format_count(vals.files[id as usize].into())),
                        t,
                    )),
            );
        if root
            && tree.is_drive_root
            && let Some(s) = tree.space
        {
            body = body
                .child(meter(s.used as f32 / s.total.max(1) as f32, t.accent, t))
                .child(label(
                    format!(
                        "已用 {} · 共 {}",
                        format_bytes(s.used),
                        format_bytes(s.total)
                    ),
                    t,
                ));
        } else {
            body = body
                .child(label(path.display().to_string(), t).text_ellipsis_middle())
                .child(note(
                    format!("修改于 {} · 创建于 {}", age(n.mtime), age(n.ctime)),
                    t,
                ));
            if !n.is_dir() {
                body = body.child(note(
                    format!(
                        "逻辑大小 {} · 磁盘占用 {}",
                        format_bytes(n.apparent),
                        format_bytes(n.alloc)
                    ),
                    t,
                ));
            }
            if id != self.view_root && path.starts_with(tree.path_of(self.view_root)) {
                let share = size as f32 / vals.size[self.view_root as usize].max(1) as f32;
                body = body.child(
                    row()
                        .flex_nowrap()
                        .child(label(format!("占当前目录 {:.1}%", 100. * share), t))
                        .child(div().flex_1().child(meter(share, t.accent, t))),
                );
            }
        }
        if self.scans.restored
            && let Some(time) = self.scans.timestamp(&tree.root_path)
        {
            body = body.child(
                row()
                    .child(note(format!("缓存 · {}扫描", age(time)), t))
                    .child(btn("fresh-scan", "刷新", t, cx, |a, _| a.rescan())),
            );
        }
        if self.scan_errors.total > 0 {
            body = body
                .child(note(format!("扫描不完整：{}", self.scan_errors), t).text_color(t.warning));
            if self.scan_errors.denied > 0 && !self.elevated {
                body = body.child(note(
                    "管理员模式可能读取更多目录。可从左栏启用极速扫描后重扫。",
                    t,
                ));
            }
        }
        if self.ai_progress.is_none() {
            let action = if !self.configured() {
                "配置 AI 服务"
            } else if root {
                "✦ AI 深度诊断"
            } else {
                "✦ 分析选中项"
            };
            body = body.child(
                primary(
                    btn("diagnose", action, t, cx, move |a, _| a.analyze(id, !root)),
                    t,
                )
                .text_center()
                .py(px(t.spacing + 3.)),
            );
            let mut options = row()
                .child(
                    btn("plan", "对话规划", t, cx, |a, _| a.show_local_plan()).text_color(t.accent),
                )
                .child(btn("usage", "软件占用", t, cx, |a, _| {
                    a.tab = MainTab::Software
                }));
            if self.prev_snapshot_time.is_some() {
                options = options.child(btn("growth", "空间变化", t, cx, |a, _| {
                    a.tab = MainTab::Changes
                }));
            }
            if id != self.view_root {
                options = options.child(btn("scope", "诊断当前目录", t, cx, |a, _| {
                    a.analyze(a.view_root, false)
                }));
            }
            if self.view_root != tree.root {
                let base = tree.root;
                options =
                    options.child(btn("whole", "诊断扫描根目录", t, cx, move |a, _| {
                        a.analyze(base, false)
                    }));
            }
            body = body.child(options);
        }
        if let Some(entry) = space_ai::knowledge::identify(&path) {
            let mut info = card(t)
                .child(heading(
                    format!("{} · {}", entry.software, entry.category),
                    t,
                ))
                .child(note(entry.description.clone(), t));
            if let Some(rule) = classify_path(&path) {
                info = info.child(row().child(badge(rule.tier, t)).child(note(
                    if entry.regenerable {
                        "可重新生成"
                    } else {
                        "可能无法重建"
                    },
                    t,
                )));
            }
            info = info.child(note(entry.side_effect.clone(), t));
            if !entry.related_processes.is_empty() {
                let running: Vec<_> = entry
                    .related_processes
                    .iter()
                    .filter(|name| {
                        self.insights.inventory.as_ref().is_some_and(|inv| {
                            inv.running
                                .iter()
                                .any(|proc| proc.eq_ignore_ascii_case(name))
                        })
                    })
                    .cloned()
                    .collect();
                info = info.child(if running.is_empty() {
                    note(
                        format!("相关进程：{}", entry.related_processes.join("、")),
                        t,
                    )
                } else {
                    note(format!("扫描时正在运行：{}", running.join("、")), t).text_color(t.warning)
                });
            }
            body = body.child(info);
        } else if let Some((_, name)) = self
            .insights
            .inventory
            .as_ref()
            .and_then(|inv| inv.locations.installed.iter().find(|(node, _)| *node == id))
        {
            body = body.child(heading(name.clone(), t)).child(note(
                "Windows 登记的安装位置。请通过应用设置或系统卸载管理。",
                t,
            ));
        } else if let Some(rule) = classify_path(&path) {
            body = body
                .child(row().child(badge(rule.tier, t)).child(note(rule.title, t)))
                .child(note(rule.side_effect, t));
        }
        let mut tools = row()
            .child(btn("locate", "定位", t, cx, move |a, _| {
                a.ctx_open_folder(id)
            }))
            .child(btn("copy", "复制路径", t, cx, move |a, cx| {
                a.ctx_copy_path(id, cx)
            }))
            .child(btn("props", "属性", t, cx, move |a, _| {
                a.ctx_show_properties(id)
            }));
        if !root
            && check_hard_redline(&path).is_none()
            && !self.blocked(&path)
            && (!n.is_dir() || classify_path(&path).is_some())
        {
            tools = tools.child(self.queue_button(id, &path, t, cx));
        }
        if root {
            tools = tools.child(btn("scan-report", "导出扫描报告", t, cx, |a, cx| {
                a.export_scan(cx)
            }));
        }
        body = body.child(tools);
        if n.is_dir() {
            let rows = self.scoped_candidates(&path);
            let low: u64 = rows
                .iter()
                .filter(|&&i| self.cleanup_items[i].tier == RiskTier::Tier0Safe)
                .map(|&i| self.cleanup_items[i].bytes)
                .sum();
            body = body.child(row().justify_between().child(heading("本地建议", t)).when(
                low > 0,
                |el| {
                    el.child(
                        label(format!("低风险 {}", format_bytes(low)), t).text_color(t.success),
                    )
                },
            ));
            for &i in rows.iter().take(4) {
                body = body.child(self.suggestion_row(i, false, t, cx));
            }
            if rows.is_empty() {
                body = body.child(note("此范围内没有匹配的本地建议。", t));
            }
            body = body.child(
                btn("all-local", "查看清理中心 →", t, cx, |a, _| {
                    a.low_only = false;
                    a.ai_only = false;
                    a.center(CleanupPage::Suggestions);
                })
                .text_color(t.accent),
            );
        }
        if self.ai_progress.is_none() && self.configured() {
            body = body.child(heading("你也可以问", t));
            let single = !n.is_dir();
            for (i, q) in [
                "为什么占用这么多空间？",
                "最近哪些目录增长最快？",
                "哪些开发缓存可以清理？",
            ]
            .into_iter()
            .enumerate()
            {
                if i == 1 && (single || self.prev_snapshot_time.is_none()) {
                    continue;
                }
                body = body.child(
                    btn(
                        format!("prompt-{i}"),
                        format!("{q} ↗"),
                        t,
                        cx,
                        move |a, _| {
                            a.request(
                                id,
                                single,
                                q.into(),
                                crate::app::assistant::Intent::Diagnose,
                            )
                        },
                    )
                    .text_color(t.accent),
                );
            }
        }
        body
    }

    pub(super) fn suggestion_row(
        &self,
        idx: usize,
        quick: bool,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let item = &self.cleanup_items[idx];
        let path = item.path.clone();
        let tooltip_text = format!("{}\n{}", path, item.side_effect);
        let mut entry = column()
            .gap(px(2.))
            .border_b_1()
            .border_color(t.border)
            .pb(px(t.spacing))
            .child(
                row()
                    .flex_nowrap()
                    .gap(px(3.))
                    .child(
                        btn(
                            format!("jump-{idx}"),
                            item.title.clone(),
                            t,
                            cx,
                            move |a, _| a.jump_path(&path),
                        )
                        .bg(t.sidebar_bg)
                        .px(px(0.))
                        .flex_1()
                        .text_color(t.accent)
                        .tooltip(tooltip(tooltip_text, t)),
                    )
                    .child(label(format_bytes(item.bytes), t).flex_shrink_0())
                    .child(
                        btn(
                            format!("add-{idx}"),
                            if item.selected { "✓" } else { "＋" },
                            t,
                            cx,
                            move |a, _| a.toggle_pending(idx),
                        )
                        .tooltip(tooltip(
                            if item.selected {
                                "移出待清理"
                            } else {
                                "加入待清理"
                            }
                            .into(),
                            t,
                        )),
                    ),
            )
            .child(label(item.path.clone(), t).text_ellipsis_middle());
        if quick && !self.scans.restored {
            entry = entry.child(note(item.side_effect.clone(), t)).child(
                row().child(badge(item.tier, t)).child(
                    btn(
                        format!("review-{idx}"),
                        super::cleanup::action_label(item.action),
                        t,
                        cx,
                        move |a, _| a.review(Some(idx)),
                    )
                    .text_color(t.accent),
                ),
            );
        } else {
            entry = entry.child(
                row()
                    .child(badge(item.tier, t))
                    .child(label(item.side_effect.clone(), t).flex_1()),
            );
        }
        entry
    }

    fn report_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let s = &self.assistant;
        let target = self.analysis_target.as_ref().unwrap();
        let r = s.current.as_ref().unwrap();
        let mut pane = column().gap(px(t.spacing + 4.));
        let current = target.node.is_some() && self.active_scan.is_none() && !self.stale_tree;
        let path = r.path.display().to_string();
        pane = pane
            .child(label(
                if current {
                    "分析对象"
                } else {
                    "上次扫描 · 只读"
                },
                t,
            ))
            .child(
                btn("report-path", path.clone(), t, cx, move |a, _| {
                    if current {
                        a.jump_path(&path)
                    }
                })
                .text_ellipsis_middle()
                .text_color(t.accent)
                .tooltip(tooltip(r.path.display().to_string(), t)),
            )
            .child(note(r.question.clone(), t));
        if !r.selected.is_empty() {
            pane = pane
                .child(note(format!("已选 {} 项", r.selected.len()), t))
                .children(
                    r.selected
                        .iter()
                        .map(|path| label(path.display().to_string(), t).text_ellipsis_middle()),
                );
        }
        if let Some(p) = &self.ai_progress {
            let partial = s.partial.split("```json").next().unwrap_or_default();
            return pane
                .child(
                    row()
                        .child(label(
                            format!("分析中 · {:.1}s", p.started.elapsed().as_secs_f32()),
                            t,
                        ))
                        .child(btn("stop-ai", "停止", t, cx, |a, _| {
                            a.invalidate_analysis();
                            a.set_notice("已取消请求，服务商可能对已生成的内容计费");
                        })),
                )
                .child(label(p.detail.clone(), t))
                .child(note(partial.to_owned(), t));
        }
        if let Some(prompt) = &s.preview {
            return pane
                .child(heading("发送预览", t))
                .child(note(
                    format!(
                        "{} · 约 {} · 不上传文件内容",
                        self.persisted.provider.name,
                        format_tokens(prompt.tokens())
                    ),
                    t,
                ))
                .child(
                    row()
                        .child(primary(
                            btn("execute-send", "确认发送", t, cx, |a, _| {
                                a.submit_prompt()
                            }),
                            t,
                        ))
                        .child(btn("cancel-send", "取消", t, cx, |a, _| {
                            a.invalidate_analysis()
                        })),
                )
                .when(self.persisted.provider.pricing.enabled, |el| {
                    el.child(note(
                        format!(
                            "按未缓存输入估算 {}{:.6} · 不含输出",
                            self.persisted.provider.currency.symbol(),
                            prompt.tokens() as f64
                                * self.persisted.provider.pricing.input_per_million
                                / 1_000_000.
                        ),
                        t,
                    ))
                })
                .child(note(prompt.system.clone(), t))
                .child(note(prompt.content.clone(), t));
        }
        if let Some(err) = &s.error {
            pane = pane.child(note(err.clone(), t).text_color(t.danger));
        } else if r.chat {
            pane = pane
                .child(render_markdown(&r.answer, t, self.inspector_width - 28.))
                .child(note(r.meta.clone(), t));
            let answer = r.answer.clone();
            pane = pane.child(
                row()
                    .child(btn("copy-chat", "复制回答", t, cx, move |a, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(answer.clone()));
                        a.set_notice("已复制回答");
                    }))
                    .when(current && r.goal == 0, |el| {
                        el.child(btn("diagnose-chat", "生成清理建议", t, cx, |a, _| {
                            a.suggest_from_chat()
                        }))
                    }),
            );
            if !r.context.is_empty() {
                pane = pane.child(btn(
                    "chat-history",
                    if s.expanded {
                        "▾ 收起对话"
                    } else {
                        "▸ 查看对话"
                    },
                    t,
                    cx,
                    |a, _| a.assistant.expanded = !a.assistant.expanded,
                ));
                if s.expanded {
                    for (question, answer) in &r.context {
                        pane = pane
                            .child(heading(question.clone(), t))
                            .child(note(answer.clone(), t));
                    }
                }
            }
        } else {
            let quick: Vec<_> = self
                .ai_matches
                .iter()
                .filter_map(|path| self.cleanup_items.iter().position(|i| &i.path == path))
                .collect();
            let total: u64 = quick.iter().map(|&idx| self.cleanup_items[idx].bytes).sum();
            let mut summary = card(t);
            if !s.expanded
                && let Some(line) = r.answer.lines().map(str::trim).find(|text| {
                    !text.is_empty()
                        && !text.starts_with(['#', '|', '`', '{'])
                        && !text.trim_matches('*').ends_with(['：', ':'])
                        && !text.trim_matches('*').ends_with("诊断")
                })
            {
                summary = summary.child(
                    note(
                        line.chars()
                            .take(180)
                            .collect::<String>()
                            .replace("**", "")
                            .replace('`', ""),
                        t,
                    )
                    .text_color(t.text),
                );
            }
            if current {
                if quick.is_empty() {
                    summary = summary
                        .child(heading("暂无通过核验的低风险项", t))
                        .child(note(no_quick_reason(r, self.ai_manual.len()), t));
                    if let Some(id) = target.node
                        && let (Some(tree), Some(vals)) = (&self.tree, &self.full_values)
                        && r.selected.is_empty()
                    {
                        let bytes = if tree.is_drive_root && tree.root == id {
                            tree.space.map(|s| s.used).unwrap_or(vals.size[id as usize])
                        } else {
                            vals.size[id as usize]
                        };
                        summary = summary.child(
                            row()
                                .child(label(format!("分析范围占用 {}", format_bytes(bytes)), t))
                                .child(
                                    btn("report-locate", "查看占用", t, cx, move |a, _| {
                                        a.locate_node(id)
                                    })
                                    .text_color(t.accent),
                                ),
                        );
                    }
                } else {
                    summary = summary
                        .child(
                            heading(format_bytes(total), t)
                                .text_2xl()
                                .text_color(t.accent),
                        )
                        .child(note(
                            format!("{} 项低风险建议通过核验 · 不等于立即释放", quick.len()),
                            t,
                        ));
                }
                if r.unmatched > 0 && (!quick.is_empty() || !r.hits.is_empty()) {
                    summary = summary.child(note(
                        format!("另有 {} 条路径未匹配，已跳过。", r.unmatched),
                        t,
                    ));
                }
                if s.manual_bytes > 0 {
                    summary = summary.child(
                        note(
                            format!("另有 {} 需人工确认", format_bytes(s.manual_bytes)),
                            t,
                        )
                        .text_color(t.warning),
                    );
                }
                if self.scans.restored && !quick.is_empty() {
                    summary = summary.child(note("缓存结果 · 可先加入待清理，再刷新复核", t));
                }
                if !quick.is_empty() {
                    summary = summary.child(primary(
                        btn(
                            "check-safe",
                            "检查低风险清理项 →",
                            t,
                            cx,
                            |a, _| {
                                a.ai_only = true;
                                a.low_only = true;
                                a.center(CleanupPage::Suggestions);
                            },
                        ),
                        t,
                    ));
                }
            }
            if !current && r.verified_count > 0 {
                summary = summary.child(note(
                    format!(
                        "当时核验：{} 项 · {}（需重扫）",
                        r.verified_count,
                        format_bytes(r.verified_bytes)
                    ),
                    t,
                ));
            }
            if current || r.verified_count > 0 {
                pane = pane.child(summary);
            }
            if !r.answer.trim().is_empty() || !r.context.is_empty() {
                pane = pane.child(btn(
                    "expand-report",
                    if s.expanded {
                        "▾ 分析详情"
                    } else {
                        "▸ 查看分析详情"
                    },
                    t,
                    cx,
                    |a, _| a.assistant.expanded = !a.assistant.expanded,
                ));
                if s.expanded && !r.answer.trim().is_empty() {
                    pane = pane.child(render_markdown(&r.answer, t, self.inspector_width - 28.));
                }
            }
            if current {
                for idx in quick {
                    pane = pane.child(self.suggestion_row(idx, true, t, cx));
                }
                if !self.ai_manual.is_empty() {
                    pane = pane.child(heading("需核实 · 仅供参考", t)).children(
                        self.ai_manual
                            .iter()
                            .enumerate()
                            .map(|(idx, (path, reason))| {
                                let jump = path.clone();
                                column()
                                    .gap(px(2.))
                                    .child(
                                        btn(
                                            format!("manual-path-{idx}"),
                                            path.clone(),
                                            t,
                                            cx,
                                            move |a, _| a.jump_path(&jump),
                                        )
                                        .text_ellipsis_middle()
                                        .text_color(t.accent)
                                        .tooltip(tooltip(path.clone(), t)),
                                    )
                                    .child(note(reason.clone(), t))
                            }),
                    );
                }
                if self.ai_blocked_redlines > 0 {
                    pane = pane.child(note(
                        format!("已拦截 {} 条受保护路径建议", self.ai_blocked_redlines),
                        t,
                    ));
                }
            }
            if s.expanded && !r.context.is_empty() {
                pane = pane.child(heading("之前的对话", t));
                for (q, ans) in &r.context {
                    pane = pane
                        .child(heading(q.clone(), t))
                        .child(note(ans.clone(), t));
                }
            }
            let text = r.answer.clone();
            pane = pane
                .child(note(r.meta.clone(), t))
                .when(!text.is_empty(), |el| {
                    el.child(btn(
                        "copy-report",
                        "复制分析结果",
                        t,
                        cx,
                        move |a, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                            a.set_notice("已复制分析结果");
                        },
                    ))
                });
        }
        pane.when(current, |el| {
            el.child(btn(
                "retry",
                if r.chat {
                    "重新回答"
                } else {
                    "重新分析"
                },
                t,
                cx,
                |a, _| a.retry_analysis(),
            ))
        })
    }
}
