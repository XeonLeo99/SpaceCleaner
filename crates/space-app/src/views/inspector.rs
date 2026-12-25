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
            pane = pane
                .gap(px(t.spacing + 3.))
                .child(note("最近 30 条 · 本机加密保存", t));
            if state.history.is_empty() {
                pane = pane.child(note("完成一次 AI 分析后可在这里找回报告。", t));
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
                let question = r.question.clone();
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
                .w_full()
                .text_center()
                .py(px(t.spacing + 3.)),
            );
            let mut options = row()
                .gap(px(2.))
                .child(link_btn(
                    "local-audit",
                    "本地诊断",
                    t,
                    cx,
                    move |a, _| a.inspect_local(id),
                ))
                .child(link_btn("plan", "对话规划", t, cx, |a, _| {
                    a.show_local_plan()
                }));
            if id != self.view_root {
                options = options.child(ghost("scope", "诊断当前目录", t, cx, |a, _| {
                    a.analyze(a.view_root, false)
                }));
            }
            if self.view_root != tree.root {
                let base = tree.root;
                options = options.child(ghost("whole", "诊断根目录", t, cx, move |a, _| {
                    a.analyze(base, false)
                }));
            }
            body = body.child(options);
        }
        if let Some(entry) = space_ai::knowledge::identify(&path) {
            let mut info = column()
                .gap(px(t.spacing))
                .p(px(t.spacing + 5.))
                .rounded(px(10.))
                .bg(t.card_bg)
                .shadow(pill_shadow(t))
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
            body = body.child(heading(name.clone(), t)).child(link_btn(
                "manage-installed-item",
                "打开 Windows 已安装的应用 →",
                t,
                cx,
                |a, _| a.manage_apps(),
            ));
        } else if let Some(rule) = classify_path(&path) {
            body = body
                .child(row().child(badge(rule.tier, t)).child(note(rule.title, t)))
                .child(note(rule.side_effect, t));
        }
        let mut tools = row()
            .gap(px(2.))
            .child(ghost("locate", "定位", t, cx, move |a, _| {
                a.ctx_open_folder(id)
            }))
            .child(ghost("copy", "复制路径", t, cx, move |a, cx| {
                a.ctx_copy_path(id, cx)
            }))
            .child(ghost("props", "属性", t, cx, move |a, _| {
                a.ctx_show_properties(id)
            }));
        if !root
            && check_hard_redline(&path).is_none()
            && !self.blocked(&path)
            && (!n.is_dir() || classify_path(&path).is_some())
        {
            tools = tools.child(self.queue_button(id, &path, t, cx));
        }
        if !self.scans.restored && self.can_junction_relocate(id) {
            tools = tools.child(
                btn(
                    format!("sel-junction-{id}"),
                    "🔗 迁移并建软链接…",
                    t,
                    cx,
                    move |a, _| a.review_junction_node(id),
                )
                .text_color(t.accent),
            );
        }
        if root {
            tools = tools.child(ghost("scan-report", "导出报告", t, cx, |a, cx| {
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
            body = body.child(
                row()
                    .pt(px(4.))
                    .border_t_1()
                    .border_color(t.border)
                    .justify_between()
                    .child(section_title("本地建议", t))
                    .when(low > 0, |el| {
                        el.child(
                            label(format!("低风险 {}", format_bytes(low)), t).text_color(t.success),
                        )
                    }),
            );
            for &i in rows.iter().take(4) {
                body = body.child(self.suggestion_row(i, t, cx));
            }
            if rows.is_empty() && check_hard_redline(&path).is_none() {
                body = body.child(link_btn(
                    "inspect-deeper",
                    "单独筛选这里的文件与重复线索 →",
                    t,
                    cx,
                    move |a, _| a.inspect_local(id),
                ));
            }
            body = body.child(link_btn(
                "all-local",
                "查看清理中心 →",
                t,
                cx,
                |a, _| {
                    a.low_only = false;
                    a.ai_only = false;
                    a.center(CleanupPage::Suggestions);
                },
            ));
        }
        if self.ai_progress.is_none() && self.configured() {
            body = body.child(
                section_title("你也可以直接问", t)
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(t.border),
            );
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
                    link_btn(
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
                    .w_full(),
                );
            }
        }
        body
    }

    pub(super) fn suggestion_row(&self, idx: usize, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let item = &self.cleanup_items[idx];
        let path = item.path.clone();
        let node = item.node;
        let file = std::path::Path::new(&item.path);
        let (title, location) = if item.manual_file() {
            (
                file.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&item.title),
                file.parent().and_then(|p| p.to_str()).unwrap_or(&item.path),
            )
        } else {
            (item.title.as_str(), item.path.as_str())
        };
        let mut details = row().gap(px(4.)).child(badge(item.tier, t));
        if title != item.title.as_str() {
            details = details.child(label(item.title.clone(), t));
        }
        if item.action != CleanupActionKind::RecycleBin {
            details = details.child(note(super::cleanup::action_label(item.action), t));
        }
        let mut actions = row().gap(px(4.));
        actions = actions.child(self.direct_button(idx, t, cx));
        if !self.scans.restored
            && item.action != CleanupActionKind::MoveAndJunction
            && self.can_junction_relocate(node)
        {
            actions = actions.child(
                btn(
                    format!("sug-junction-{idx}"),
                    "🔗 迁移软链接…",
                    t,
                    cx,
                    move |a, _| a.review_junction_node(node),
                )
                .text_color(t.accent),
            );
        }
        actions = actions.child(
            ghost(format!("open-{idx}"), "定位", t, cx, move |a, _| {
                a.ctx_open_folder(node)
            })
            .px(px(6.)),
        );
        if self.assistant.local_review.contains(&idx) || self.ai_matches.contains(&item.path) {
            actions = actions.child(
                ghost(
                    format!("keep-finding-{idx}"),
                    "本次保留",
                    t,
                    cx,
                    move |a, _| a.dismiss_finding(idx),
                )
                .px(px(6.)),
            );
        }
        column()
            .gap(px(3.))
            .border_b_1()
            .border_color(t.border)
            .pb(px(t.spacing))
            .child(
                row()
                    .flex_nowrap()
                    .child(
                        btn(
                            format!("jump-{idx}"),
                            title.to_owned(),
                            t,
                            cx,
                            move |a, _| a.jump_path(&path),
                        )
                        .bg(gpui::rgba(0))
                        .shadow(Vec::new())
                        .p(px(0.))
                        .flex_1()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_ellipsis_middle(),
                    )
                    .child(heading(format_bytes(item.bytes), t).flex_shrink_0()),
            )
            .child(label(location.to_owned(), t).text_ellipsis_middle())
            .child(details)
            .when(
                !item.rebuildable()
                    || !self.assistant.local_review.contains(&idx)
                    || !self.show_result,
                |el| el.child(note(item.side_effect.clone(), t)),
            )
            .child(actions)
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
                .when(
                    r.path.to_string_lossy().chars().count() as f32 * 10.
                        > self.inspector_width - 52.,
                    |el| el.tooltip(tooltip(r.path.display().to_string(), t)),
                ),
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
        }
        if s.error.is_some() && (r.chat || r.evidence.is_none()) {
            return pane.when(current, |el| {
                el.child(btn("retry-error", "重试", t, cx, |a, _| {
                    a.retry_analysis()
                }))
            });
        }
        if r.chat {
            pane = pane
                .child(render_markdown(&r.answer, t, self.inspector_width - 28.))
                .child(note(r.meta.clone(), t));
            if current && let Some(actions) = self.quick_cleanup_actions(r, t, cx) {
                pane = pane.child(actions);
            }
            let answer = r.answer.clone();
            pane = pane.child(
                row()
                    .child(ghost("copy-chat", "复制回答", t, cx, move |a, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(answer.clone()));
                        a.set_notice("已复制回答");
                    }))
                    .when(current && r.goal == 0, |el| {
                        el.child(link_btn(
                            "diagnose-chat",
                            "✦ 生成结构化清理清单",
                            t,
                            cx,
                            |a, _| a.suggest_from_chat(),
                        ))
                    }),
            );
            if !r.context.is_empty() {
                pane = pane.child(
                    ghost(
                        "chat-history",
                        if s.expanded {
                            "▾ 收起对话"
                        } else {
                            "▸ 查看对话"
                        },
                        t,
                        cx,
                        |a, _| a.assistant.expanded = !a.assistant.expanded,
                    )
                    .px(px(4.))
                    .text_color(t.accent),
                );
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
            if current {
                if !s.dismissed.is_empty() {
                    pane = pane.child(
                        row()
                            .child(note(format!("本次已保留 {} 项", s.dismissed.len()), t))
                            .child(btn(
                                "restore-finding",
                                "撤销上次保留",
                                t,
                                cx,
                                |a, _| a.restore_finding(),
                            )),
                    );
                }
                if !quick.is_empty() || !s.local_review.is_empty() {
                    pane = pane.child(self.diagnosis_actions(&quick, t, cx));
                }
                if let Some(e) = &r.evidence {
                    pane = pane.child(self.diagnosis_sources(e, t, cx));
                }
                if r.unmatched > 0
                    || matches!(
                        r.suggestion_status,
                        space_ai::client::SuggestionStatus::Invalid
                    )
                {
                    pane = pane.child(
                        note(no_quick_reason(r, self.ai_manual.len()), t).text_color(t.warning),
                    );
                }
            } else if r.verified_count > 0 {
                pane = pane.child(note(
                    format!(
                        "当时核验：{} 项 · {}（需重扫）",
                        r.verified_count,
                        format_bytes(r.verified_bytes)
                    ),
                    t,
                ));
            }
            if !r.answer.trim().is_empty() || !r.context.is_empty() {
                pane = pane.child(
                    ghost(
                        "expand-report",
                        if s.expanded {
                            "▾ AI 解读"
                        } else {
                            "▸ 查看 AI 解读"
                        },
                        t,
                        cx,
                        |a, _| a.assistant.expanded = !a.assistant.expanded,
                    )
                    .px(px(4.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.accent),
                );
                if s.expanded && !r.answer.trim().is_empty() {
                    pane = pane.child(render_markdown(&r.answer, t, self.inspector_width - 28.));
                    if current && !s.local_review.is_empty() {
                        pane = pane.child(primary(
                            btn(
                                "review-from-ai",
                                format!("逐项决定 · {} 项待复核", s.local_review.len()),
                                t,
                                cx,
                                |a, _| {
                                    a.ai_only = true;
                                    a.low_only = false;
                                    a.center(CleanupPage::Suggestions);
                                },
                            ),
                            t,
                        ));
                    }
                }
            }
            if current
                && quick.is_empty()
                && s.local_review.is_empty()
                && s.dismissed.is_empty()
                && let Some(actions) = self.quick_cleanup_actions(r, t, cx)
            {
                pane = pane.child(actions);
            }
            if current {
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
            let local_only = r.local_only;
            return pane
                .child(note(r.meta.clone(), t))
                .when(!text.is_empty() || current, |el| {
                    el.child(
                        row()
                            .gap(px(2.))
                            .when(!text.is_empty(), |row_el| {
                                row_el.child(ghost(
                                    "copy-report",
                                    "复制结果",
                                    t,
                                    cx,
                                    move |a, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            text.clone(),
                                        ));
                                        a.set_notice("已复制分析结果");
                                    },
                                ))
                            })
                            .when(current, |row_el| {
                                row_el.child(link_btn(
                                    "retry",
                                    if local_only {
                                        "✦ 补充 AI 解读"
                                    } else {
                                        "重新分析"
                                    },
                                    t,
                                    cx,
                                    move |a, _| {
                                        if local_only {
                                            if let Some(target) = &a.analysis_target
                                                && let Some(id) = target.node
                                            {
                                                a.analyze(id, target.single);
                                            }
                                        } else {
                                            a.retry_analysis()
                                        }
                                    },
                                ))
                            }),
                    )
                });
        }
        let local_only = r.local_only;
        pane.when(current, |el| {
            el.child(link_btn(
                "retry-chat",
                if local_only {
                    "✦ 补充 AI 解读"
                } else {
                    "重新回答"
                },
                t,
                cx,
                move |a, _| a.retry_analysis(),
            ))
        })
    }

    fn quick_cleanup_actions(
        &self,
        r: &crate::app::assistant::Report,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let tree = self.tree.as_ref()?;
        let vals = self.full_values.as_ref()?;
        let target_id = self
            .analysis_target
            .as_ref()
            .and_then(|tgt| tgt.node)
            .or_else(|| tree.find_node_by_path(&r.path))?;
        let scope_id = target_id;

        let mut body = column().gap(px(t.spacing + 1.));
        let mut has_content = false;
        let scoped = self.scoped_candidates(&r.path);
        if !scoped.is_empty() {
            has_content = true;
            body = body.child(section_title(
                format!("范围内的快捷清理（{} 项）", scoped.len()),
                t,
            ));
            for &idx in scoped.iter().take(4) {
                body = body.child(self.suggestion_row(idx, t, cx));
            }
            return has_content.then_some(body);
        }

        // Collect deletable individual files not already displayed in `diagnosis_sources`.
        let mut already_shown: std::collections::HashSet<u32> = std::collections::HashSet::new();
        if !r.chat
            && let Some(ev) = &r.evidence
        {
            for src in &ev.sources {
                already_shown.insert(src.node);
                if let Some(fid) = src.largest {
                    already_shown.insert(fid);
                }
            }
        }
        let mut files: Vec<u32> = Vec::new();
        let push_file = |files: &mut Vec<u32>, fid: u32| {
            if already_shown.contains(&fid) {
                return;
            }
            let n = &tree.nodes[fid as usize];
            if fid == tree.root || n.is_dir() || n.is_pseudo() || vals.size[fid as usize] == 0 {
                return;
            }
            let p = tree.path_of(fid);
            if check_hard_redline(&p).is_some() || self.blocked(&p) || !self.report_recyclable(fid)
            {
                return;
            }
            if !files.contains(&fid) {
                files.push(fid);
            }
        };

        if !tree.nodes[scope_id as usize].is_dir() {
            push_file(&mut files, scope_id);
        }
        for hit in &r.hits {
            if let Some(fid) = tree.find_node_by_path(std::path::Path::new(&hit.path)) {
                push_file(&mut files, fid);
            }
        }
        if files.is_empty() && r.chat && tree.nodes[scope_id as usize].is_dir() {
            for (fid, bytes) in
                tree.top_largest_files(scope_id, space_core::model::SizeMode::OnDisk, 5)
            {
                if bytes >= (1 << 20) {
                    push_file(&mut files, fid);
                }
            }
        }

        if !files.is_empty() {
            has_content = true;
            body = body.child(section_title("快捷删除（先核对后移入回收站）", t));
            let mut list = group_list(t);
            for (i, &fid) in files.iter().take(4).enumerate() {
                let p = tree.path_of(fid);
                let full = p.display().to_string();
                let name = tree.nodes[fid as usize].name().to_string();
                let bytes = vals.size[fid as usize];
                list = list.child(
                    column()
                        .gap(px(3.))
                        .px(px(10.))
                        .py(px(8.))
                        .when(i > 0, |el| el.border_t_1().border_color(t.border))
                        .child(
                            row()
                                .flex_nowrap()
                                .justify_between()
                                .child(
                                    label(name, t)
                                        .flex_1()
                                        .text_color(t.text)
                                        .font_weight(gpui::FontWeight::SEMIBOLD),
                                )
                                .child(
                                    label(format_bytes(bytes), t)
                                        .flex_shrink_0()
                                        .text_color(t.accent),
                                ),
                        )
                        .child(
                            label(full.clone(), t)
                                .text_ellipsis_middle()
                                .id(SharedString::from(format!("q-file-p-{fid}")))
                                .tooltip(tooltip(full, t)),
                        )
                        .child(
                            row()
                                .gap(px(4.))
                                .child(ghost(
                                    format!("q-file-loc-{fid}"),
                                    "定位",
                                    t,
                                    cx,
                                    move |a, _| a.ctx_open_folder(fid),
                                ))
                                .when(!self.scans.restored, |r| {
                                    r.child(
                                        btn(
                                            format!("q-file-del-{fid}"),
                                            "移入回收站…",
                                            t,
                                            cx,
                                            move |a, _| a.review_manual_node(fid),
                                        )
                                        .bg(t.danger_soft)
                                        .text_color(t.danger),
                                    )
                                }),
                        ),
                );
            }
            body = body.child(list);
        }

        if r.chat && tree.nodes[scope_id as usize].is_dir() && check_hard_redline(&r.path).is_none()
        {
            has_content = true;
            body = body.child(
                row()
                    .gap(px(2.))
                    .child(link_btn(
                        "q-big-files",
                        "查看大文件 →",
                        t,
                        cx,
                        move |a, _| a.inspect_files(scope_id, false),
                    ))
                    .child(link_btn(
                        "q-dupes",
                        "查找重复文件 →",
                        t,
                        cx,
                        move |a, _| a.inspect_files(scope_id, true),
                    ))
                    .child(ghost("q-open-dir", "打开目录", t, cx, move |a, _| {
                        a.ctx_open_folder(scope_id)
                    })),
            );
        }
        has_content.then_some(body)
    }
}
