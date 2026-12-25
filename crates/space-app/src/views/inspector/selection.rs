use super::*;

impl SpaceCleanerApp {
    pub(super) fn selection_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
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

    pub(in crate::views) fn suggestion_row(
        &self,
        idx: usize,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Div {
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
            details = details.child(note(crate::views::cleanup::action_label(item.action), t));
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
                        .border_color(gpui::rgba(0))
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
}
