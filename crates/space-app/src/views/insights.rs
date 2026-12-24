use super::*;
use space_ai::{knowledge, planner::Plan};

pub(super) fn forecast(plan: &Plan, t: AppleTheme) -> Div {
    if plan.recyclable > 0 && plan.immediate == 0 && plan.backup == 0 {
        return card(t)
            .child(heading(
                format!("将移入回收站约 {}", format_bytes(plan.recyclable)),
                t,
            ))
            .child(note(
                "可在「清理中心 → 回收站」还原。彻底删除后才会腾出空间。",
                t,
            ));
    }
    card(t)
        .child(
            row().justify_between().child(heading("清理预演", t)).child(
                heading(format!("预计可腾出 {}", format_bytes(plan.immediate)), t)
                    .text_color(t.success),
            ),
        )
        .when(plan.recyclable > 0, |el| {
            el.child(note(
                format!(
                    "另有 {} 移入回收站，清空后才释放。",
                    format_bytes(plan.recyclable)
                ),
                t,
            ))
        })
        .when(plan.backup > 0, |el| {
            el.child(note(
                format!(
                    "另有 {} 转存到其他盘：原盘腾出空间，电脑总占用不变。",
                    format_bytes(plan.backup)
                ),
                t,
            ))
        })
}

impl SpaceCleanerApp {
    pub(super) fn software_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let mut pane = scroll(format!(
            "software-{:?}-{}",
            self.insights.expanded, self.insights.show_unassigned
        ));
        let (Some(inv), Some(tree), Some(vals)) =
            (&self.insights.inventory, &self.tree, &self.full_values)
        else {
            return pane.child(note("正在按软件归类…", t)).into_any_element();
        };
        let total = vals.size[tree.root as usize];
        let locations = &inv.locations;
        let classified = total.saturating_sub(locations.remaining);
        let unknown = self.insights.show_unassigned || (classified == 0 && total > 0);
        let mut rows: Vec<_> = inv.usage.iter().enumerate().collect();
        let by_risk = self.insights.by_risk;
        rows.sort_by_key(|(_, entry)| {
            std::cmp::Reverse(if by_risk {
                entry.low_risk_bytes
            } else {
                entry.bytes
            })
        });
        if let Some(idx) = self.insights.expanded
            && let Some(at) = rows.iter().position(|(id, _)| *id == idx)
        {
            let expanded = rows.remove(at);
            rows.insert(0, expanded);
        }
        pane = pane
            .child(
                row()
                    .justify_between()
                    .child(heading(
                        format!(
                            "已扫描 {} · {} 个文件",
                            format_bytes(total),
                            format_count(vals.files[tree.root as usize].into())
                        ),
                        t,
                    ))
                    .when(!unknown && rows.len() > 1, |r| {
                        r.child(ghost(
                            "sort-apps",
                            if by_risk {
                                "低风险 ↓"
                            } else {
                                "总占用 ↓"
                            },
                            t,
                            cx,
                            |a, _| a.insights.by_risk = !a.insights.by_risk,
                        ))
                    }),
            )
            .child(
                label(tree.root_path.display().to_string(), t)
                    .text_ellipsis_middle()
                    .flex_shrink_0(),
            )
            .child(meter(classified as f32 / total.max(1) as f32, t.accent, t))
            .child(
                seg_track(t)
                    .when(classified > 0, |r| {
                        r.child(seg_item(
                            "known-apps",
                            format!("已归属 {}", format_bytes(classified)),
                            !unknown,
                            t,
                            cx,
                            |a, _| a.insights.show_unassigned = false,
                        ))
                    })
                    .when(locations.remaining > 0, |r| {
                        r.child(seg_item(
                            "unassigned-apps",
                            format!("未归属 {}", format_bytes(locations.remaining)),
                            unknown,
                            t,
                            cx,
                            |a, _| a.insights.show_unassigned = true,
                        ))
                    }),
            );
        if self.scan_errors.total > 0 {
            pane = pane.child(
                note(
                    format!("扫描不完整：{}。仅统计已读取的内容。", self.scan_errors),
                    t,
                )
                .text_color(t.warning),
            );
        }
        if total == 0 {
            return pane
                .child(note("没有读到占用空间的文件，请核对扫描范围与权限。", t))
                .into_any_element();
        }
        if unknown {
            if classified == 0 {
                pane = pane.child(heading("暂未匹配到软件安装目录或已知数据目录", t));
            }
            pane = pane.child(note(
                "按未归属占用列出最多 12 个一级目录或文件，已扣除识别出的软件占用。请先查看内容，再判断用途。", t,
            ));
            for &(id, bytes) in &locations.unassigned {
                let n = &tree.nodes[id as usize];
                let path = tree.path_of(id);
                let full = path.display().to_string();
                let selected = self.selected_node == Some(id);
                let mut entry = card(t)
                    .when(selected, |c| c.border_color(t.accent))
                    .child(
                        row()
                            .flex_nowrap()
                            .child(
                                btn(
                                    format!("unknown-{id}"),
                                    n.name().to_owned(),
                                    t,
                                    cx,
                                    move |a, _| {
                                        a.select_node(id);
                                        a.show_result = false;
                                        a.insights.dialogue.open = false;
                                        a.assistant.history_open = false;
                                        a.show_inspector = true;
                                    },
                                )
                                .flex_1()
                                .text_color(t.accent)
                                .tooltip(tooltip(full, t)),
                            )
                            .child(heading(format_bytes(bytes), t)),
                    )
                    .child(meter(
                        bytes as f32 / locations.remaining.max(1) as f32,
                        t.accent,
                        t,
                    ));
                let mut actions = row()
                    .child(note(
                        if n.is_dir() {
                            format!(
                                "目录共 {} 个文件",
                                format_count(vals.files[id as usize].into())
                            )
                        } else {
                            "文件".into()
                        },
                        t,
                    ))
                    .child(btn(
                        format!("inspect-{id}"),
                        "查看内容",
                        t,
                        cx,
                        move |a, _| a.locate_node(id),
                    ));
                if check_hard_redline(&path).is_none() && !self.blocked(&path) {
                    actions = actions.child(btn(
                        format!("inspect-local-{id}"),
                        "本地诊断",
                        t,
                        cx,
                        move |a, _| a.inspect_local(id),
                    ));
                    actions = actions.child(
                        btn(format!("explain-{id}"), "✦ 分析", t, cx, move |a, _| {
                            a.analyze(id, true)
                        })
                        .text_color(t.accent),
                    );
                }
                entry = entry.child(actions);
                pane = pane.child(entry);
            }
            let root = tree.root;
            return pane
                .child(btn(
                    "all-usage",
                    "在空间分析中查看全部 →",
                    t,
                    cx,
                    move |a, _| a.locate_node(root),
                ))
                .into_any_element();
        }
        if !rows.is_empty() {
            pane = pane.child(section_title(format!("知识库匹配 · {} 项", rows.len()), t));
        }
        let mut sw_list = group_list(t);
        for (index, app) in rows {
            let open = self.insights.expanded == Some(index);
            let name = app.software.clone();
            let keep = self.insights.keep_software.contains(&name);
            let hover_bg = t.text.opacity(0.035);
            let mut entry = column()
                .gap(px(t.spacing + 1.))
                .px(px(12.))
                .py(px(t.spacing + 5.))
                .border_b_1()
                .border_color(t.border)
                .hover(move |s| s.bg(hover_bg))
                .child(
                    row()
                        .flex_nowrap()
                        .child(
                            ghost(
                                format!("app-{index}"),
                                format!("{} {}", if open { "▾" } else { "▸" }, name),
                                t,
                                cx,
                                move |a, _| a.insights.expanded = (!open).then_some(index),
                            )
                            .flex_1()
                            .px(px(2.))
                            .text_color(t.text)
                            .font_weight(gpui::FontWeight::SEMIBOLD),
                        )
                        .child(heading(format_bytes(app.bytes), t)),
                )
                .child(meter(app.bytes as f32 / total.max(1) as f32, t.accent, t))
                .child(
                    row()
                        .justify_between()
                        .child(note(
                            format!(
                                "{} 处 · {}",
                                app.roots.len(),
                                if app.low_risk_bytes == 0 {
                                    "暂无低风险项".into()
                                } else {
                                    format!("低风险 {}", format_bytes(app.low_risk_bytes))
                                }
                            ),
                            t,
                        ))
                        .child(
                            row()
                                .gap(px(2.))
                                .child(
                                    ghost(
                                        format!("keep-{index}"),
                                        if keep {
                                            "✓ 规划已排除"
                                        } else {
                                            "规划时保留"
                                        },
                                        t,
                                        cx,
                                        move |a, _| a.toggle_keep(name.clone()),
                                    )
                                    .when(keep, |b| b.text_color(t.success)),
                                )
                                .child(link_btn(
                                    format!("app-ai-{index}"),
                                    "✦ 分析",
                                    t,
                                    cx,
                                    move |a, _| a.software_ai(index),
                                )),
                        ),
                );
            if open {
                for &node in &app.roots {
                    let path = tree.path_of(node);
                    let full = path.display().to_string();
                    if let Some(rule) = knowledge::identify(&path) {
                        entry = entry
                            .child(
                                row()
                                    .justify_between()
                                    .child(heading(rule.category.clone(), t))
                                    .child(label(format_bytes(vals.size[node as usize]), t)),
                            )
                            .child(note(rule.description.clone(), t))
                            .child(note(rule.side_effect.clone(), t));
                    }
                    let jump = full.clone();
                    entry = entry.child(
                        row()
                            .flex_nowrap()
                            .child(
                                link_btn(
                                    format!("root-{node}"),
                                    full.clone(),
                                    t,
                                    cx,
                                    move |a, _| a.jump_path(&jump),
                                )
                                .flex_1()
                                .text_ellipsis_middle()
                                .tooltip(tooltip(full, t)),
                            )
                            .when(!self.blocked(&path), |r| {
                                r.child(ghost(
                                    format!("protect-{node}"),
                                    "保护",
                                    t,
                                    cx,
                                    move |a, _| a.exclude_path(path.clone(), true),
                                ))
                            }),
                    );
                }
                if app.roots.len() > 20 {
                    entry = entry.child(note("AI 仅分析前 20 个目录。", t));
                }
            }
            sw_list = sw_list.child(entry);
        }
        if !inv.usage.is_empty() {
            pane = pane.child(sw_list);
        }
        if !locations.installed.is_empty() {
            pane = pane
                .child(heading(
                    format!("Windows 登记的安装位置 · {} 处", locations.installed.len()),
                    t,
                ))
                .child(note("按安装目录估算，可能包含用户数据。", t))
                .child(btn(
                    "manage-installed",
                    "打开 Windows 已安装的应用",
                    t,
                    cx,
                    |a, _| a.manage_apps(),
                ));
            for (id, name) in locations
                .installed
                .iter()
                .take(self.insights.installed_limit)
            {
                let id = *id;
                let path = tree.path_of(id).display().to_string();
                pane = pane.child(
                    card(t)
                        .child(
                            row()
                                .flex_nowrap()
                                .child(heading(name.clone(), t).truncate().flex_1())
                                .child(label(format_bytes(vals.size[id as usize]), t)),
                        )
                        .child(
                            btn(
                                format!("installed-{id}"),
                                path.clone(),
                                t,
                                cx,
                                move |a, _| a.locate_node(id),
                            )
                            .text_ellipsis_middle()
                            .text_color(t.accent)
                            .tooltip(tooltip(path, t)),
                        ),
                );
            }
            if locations.installed.len() > self.insights.installed_limit {
                pane = pane.child(btn(
                    "more-installs",
                    "显示更多安装位置",
                    t,
                    cx,
                    |a, _| a.insights.installed_limit += 20,
                ));
            }
        }
        pane.child(note("软件总占用不等于可清理容量。", t))
            .child(btn("plan-apps", "按容量规划 →", t, cx, |a, _| {
                a.center(CleanupPage::Plan)
            }))
            .into_any_element()
    }

    pub(super) fn plan_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let Some(tree) = &self.tree else {
            return column().child(note("请先扫描一个磁盘或目录。", t));
        };
        let state = &self.insights;
        let mut pane = column()
            .child(heading("按容量规划 · 本地计算", t))
            .child(
                label(
                    format!("范围：{}", tree.path_of(self.view_root).display()),
                    t,
                )
                .text_ellipsis_middle(),
            )
            .child(
                row()
                    .flex_nowrap()
                    .child(note("目标 GB", t))
                    .child(self.field(ActiveField::Goal, "输入容量", t, cx))
                    .children([5, 10, 20, 50].into_iter().map(|gb| {
                        btn(format!("plan-{gb}"), gb.to_string(), t, cx, move |a, _| {
                            a.insights.goal = gb.to_string();
                            a.insights.plan = None;
                        })
                    })),
            )
            .child(
                row()
                    .children(["保守", "均衡", "深度"].into_iter().enumerate().map(
                        |(index, title)| {
                            btn(format!("strategy-{index}"), title, t, cx, move |a, _| {
                                a.insights.strategy = index;
                                a.insights.plan = None;
                            })
                            .when(state.strategy == index, |b| primary(b, t))
                        },
                    ))
                    .child(note(
                        [
                            "只列低风险项",
                            "包含需留意的缓存和构建产物",
                            "包含需手动确认的项目",
                        ][state.strategy],
                        t,
                    )),
            )
            .child(
                row()
                    .child(note("保留最近", t))
                    .children([0, 7, 30, 90].into_iter().map(|days| {
                        btn(
                            format!("keep-days-{days}"),
                            if days == 0 {
                                "不限".to_owned()
                            } else {
                                format!("{days} 天")
                            },
                            t,
                            cx,
                            move |a, _| {
                                a.insights.keep_days = days;
                                a.insights.plan = None;
                            },
                        )
                        .when(state.keep_days == days, |b| primary(b, t))
                    })),
            )
            .child(
                row()
                    .child(
                        btn(
                            "keep-dev",
                            if state.keep_development {
                                "✓ 保留开发环境"
                            } else {
                                "保留开发环境"
                            },
                            t,
                            cx,
                            |a, _| {
                                a.insights.keep_development = !a.insights.keep_development;
                                a.insights.plan = None;
                            },
                        )
                        .when(state.keep_development, |b| b.text_color(t.success)),
                    )
                    .child(
                        btn(
                            "keep-models",
                            if state.keep_models {
                                "✓ 保留 AI 模型"
                            } else {
                                "保留 AI 模型"
                            },
                            t,
                            cx,
                            |a, _| {
                                a.insights.keep_models = !a.insights.keep_models;
                                a.insights.plan = None;
                            },
                        )
                        .when(state.keep_models, |b| b.text_color(t.success)),
                    )
                    .child(btn(
                        "plan-software",
                        "选择保留的软件 →",
                        t,
                        cx,
                        |a, _| a.tab = MainTab::Software,
                    )),
            );
        if !state.keep_software.is_empty() {
            pane =
                pane.child(
                    row().children(state.keep_software.iter().cloned().enumerate().map(
                        |(i, name)| {
                            btn(
                                format!("remove-keep-{i}"),
                                format!("{name} ×"),
                                t,
                                cx,
                                move |a, _| a.toggle_keep(name.clone()),
                            )
                        },
                    )),
                );
        }
        pane = pane
            .child(row().child(self.field(
                ActiveField::PlanRequest,
                "例如：保留最近 14 天，不要动 Chrome",
                t,
                cx,
            )))
            .child(
                row()
                    .child(primary(
                        btn("make-plan", "生成方案", t, cx, |a, _| a.plan()),
                        t,
                    ))
                    .child(btn("edit-chat", "对话调整", t, cx, |a, _| {
                        a.show_local_plan()
                    }))
                    .child(note("不调用 AI，不自动勾选。", t)),
            );
        if self.scans.restored {
            pane =
                pane.child(note("正在使用缓存；执行前需刷新并重新核对。", t).text_color(t.warning));
        }
        let Some(plan) = state.plan.as_ref().filter(|p| p.root == self.view_root) else {
            return pane;
        };
        let p = &plan.policy;
        let result = &plan.result;
        let kept = state.retained();
        if !state.dialogue.open {
            pane = pane.child(self.plan_memory("form", t, cx));
        }
        if state.dialogue.retired > 0 {
            pane = pane.child(
                note(
                    format!(
                        "已移除 {} 个与保留条件冲突的勾选项。",
                        state.dialogue.retired
                    ),
                    t,
                )
                .text_color(t.warning),
            );
        }
        if !plan.request.is_empty() || !kept.is_empty() {
            pane = pane.child(
                note(
                    format!(
                        "保护条件：{}。",
                        if kept.is_empty() {
                            "无".into()
                        } else {
                            kept.join("、")
                        }
                    ),
                    t,
                )
                .text_color(t.warning),
            );
        }
        pane = pane
            .child(forecast(result, t))
            .child(meter(
                result.immediate as f32 / p.goal.max(1) as f32,
                t.accent,
                t,
            ))
            .child(note(
                format!(
                    "目标 {} · 直接释放还差 {} · 已排除 {} 项",
                    format_bytes(p.goal),
                    format_bytes(result.shortfall),
                    result.excluded_count
                ),
                t,
            ));
        if result.indices.is_empty() {
            let root = plan.root;
            return pane
                .child(note(
                    "当前策略下没有整项建议。可另查单文件、缓存子项及重复线索。",
                    t,
                ))
                .child(btn(
                    "plan-find-files",
                    "在方案范围内继续诊断 →",
                    t,
                    cx,
                    move |a, _| a.inspect_local(root),
                ));
        }
        pane = pane.child(
            row()
                .justify_between()
                .child(heading(
                    format!("{} 项 · 逐项选择", result.indices.len()),
                    t,
                ))
                .child(
                    btn("explain-plan", "✦ AI 解读方案", t, cx, |a, _| {
                        a.explain_plan()
                    })
                    .text_color(t.accent),
                ),
        );
        for &i in &result.indices {
            let item = &self.cleanup_items[i];
            pane = pane.child(
                card(t)
                    .child(
                        row()
                            .justify_between()
                            .child(heading(item.title.clone(), t))
                            .child(label(format_bytes(item.bytes), t)),
                    )
                    .child(
                        label(item.path.clone(), t)
                            .text_ellipsis_middle()
                            .id(SharedString::from(format!("planned-{i}")))
                            .tooltip(tooltip(item.path.clone(), t)),
                    )
                    .child(note(item.side_effect.clone(), t))
                    .child(
                        row()
                            .child(badge(item.tier, t))
                            .child(note(super::cleanup::action_label(item.action), t))
                            .child(Self::pending_button(
                                format!("plan-add-{i}"),
                                item.selected,
                                t,
                                cx,
                                move |a| a.toggle_pending(i),
                            )),
                    ),
            );
        }
        pane
    }
}
