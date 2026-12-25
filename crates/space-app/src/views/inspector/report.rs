use super::*;

impl SpaceCleanerApp {
    pub(super) fn report_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let s = &self.assistant;
        let target = self.analysis_target.as_ref().unwrap();
        let r = s.current.as_ref().unwrap();
        let mut pane = column().gap(px(t.spacing + 4.));
        let current = target.node.is_some() && self.active_scan.is_none() && !self.stale_tree;
        let path = r.path.display().to_string();
        let is_smart_audit = r.is_audit || r.question.starts_with("请结合本地扫描与规则分类");
        let display_title = if is_smart_audit {
            "✦ AI 深度清理体检".to_owned()
        } else {
            r.question.clone()
        };

        pane = pane
            .child(
                row()
                    .justify_between()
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
                        .px(px(6.))
                        .py(px(2.))
                        .text_ellipsis_middle()
                        .text_color(t.accent)
                        .tooltip(tooltip(r.path.display().to_string(), t)),
                    ),
            )
            .child(
                div()
                    .id("report-heading")
                    .tooltip(tooltip(r.question.clone(), t))
                    .child(heading(display_title, t)),
            );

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
                .child(render_markdown(partial, t, self.inspector_width - 28.));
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

            // 1) Put AI Markdown commentary front and center right at the top!
            if !r.answer.trim().is_empty() {
                pane = pane.child(
                    card(t)
                        .shadow(pill_shadow(t))
                        .child(
                            row()
                                .id("expand-report-row")
                                .justify_between()
                                .cursor_pointer()
                                .hover(|st| st.bg(t.text.opacity(0.035)))
                                .on_click(cx.listener(|a, _, _, cx| {
                                    a.assistant.expanded = !a.assistant.expanded;
                                    cx.notify();
                                }))
                                .child(heading("✦ AI 深度分析结论", t).text_color(t.accent))
                                .child(
                                    label(
                                        if s.expanded {
                                            "收起 ▴"
                                        } else {
                                            "展开 ▾"
                                        },
                                        t,
                                    )
                                    .px(px(4.)),
                                ),
                        )
                        .when(s.expanded, |c| {
                            c.child(render_markdown(&r.answer, t, self.inspector_width - 52.))
                        }),
                );
            }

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

                // 2) Avoid duplicating the entire cleanup action deck when user is already on Cleanup workbench!
                let in_cleanup_workbench = self.tab == MainTab::Cleanup;
                if !quick.is_empty() || !s.local_review.is_empty() {
                    if in_cleanup_workbench {
                        let junction_hits = r
                            .hits
                            .iter()
                            .filter(|h| h.action == "move_junction")
                            .count();
                        pane = pane.child(
                            card(t)
                                .bg(t.accent_soft)
                                .child(heading("已同步至左侧清理工作台", t))
                                .child(note(
                                    format!(
                                        "本次体检已标注：可安全清理 {} 项 · 人工复核 {} 项{}",
                                        quick.len(),
                                        s.local_review.len(),
                                        if junction_hits > 0 {
                                            format!(" · 软链接迁移建议 {junction_hits} 项")
                                        } else {
                                            String::new()
                                        }
                                    ),
                                    t,
                                ))
                                .child(
                                    row()
                                        .gap(px(4.))
                                        .when(!quick.is_empty(), |row_el| {
                                            row_el.child(primary(
                                                btn(
                                                    "copilot-adopt-ai",
                                                    "一键采纳 AI 推荐",
                                                    t,
                                                    cx,
                                                    |a, _| a.adopt_ai_recommendations(),
                                                ),
                                                t,
                                            ))
                                        })
                                        .child(btn(
                                            "copilot-filter-ai",
                                            if self.ai_only {
                                                "显示全部分类"
                                            } else {
                                                "在中间只看 AI 建议 →"
                                            },
                                            t,
                                            cx,
                                            |a, _| {
                                                a.ai_only = !a.ai_only;
                                                a.center(CleanupPage::Suggestions);
                                            },
                                        )),
                                ),
                        );
                    } else {
                        pane = pane.child(self.diagnosis_actions(&quick, t, cx));
                    }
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
            if current
                && self.tab != MainTab::Cleanup
                && quick.is_empty()
                && s.local_review.is_empty()
                && s.dismissed.is_empty()
                && let Some(actions) = self.quick_cleanup_actions(r, t, cx)
            {
                pane = pane.child(actions);
            }
            if current && self.ai_blocked_redlines > 0 {
                pane = pane.child(note(
                    format!("已拦截 {} 条受保护路径建议", self.ai_blocked_redlines),
                    t,
                ));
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
