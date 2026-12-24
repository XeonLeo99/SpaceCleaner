//! Present measured data and actions separately from the model's prose.
use super::*;
use crate::app::assistant::evidence::Evidence;

impl SpaceCleanerApp {
    pub(super) fn diagnosis_actions(
        &self,
        quick: &[usize],
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = column();
        if !quick.is_empty() {
            let mut direct = 0;
            let mut recycle = 0;
            for &i in quick {
                let item = &self.cleanup_items[i];
                if matches!(item.action, CleanupActionKind::Official(_)) {
                    direct += item.bytes;
                } else {
                    recycle += item.bytes;
                }
            }
            let mut summary = card(t).child(heading(
                format!("本地规则匹配 · {} 项低风险", quick.len()),
                t,
            ));
            if direct > 0 {
                summary = summary.child(
                    heading(format!("工具清理预计释放 {}", format_bytes(direct)), t)
                        .text_color(t.success),
                );
            }
            if recycle > 0 {
                summary = summary.child(note(
                    format!("可移入回收站 {} · 不立即释放", format_bytes(recycle)),
                    t,
                ));
            }
            if self.scans.restored {
                summary = summary.child(note("当前为缓存结果，执行前需刷新复核。", t));
            }
            summary = summary.child(primary(
                btn(
                    "check-safe",
                    "查看本次低风险清单 →",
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
            body = body.child(summary);
            for &i in quick.iter().take(3) {
                let item = &self.cleanup_items[i];
                body = body.child(
                    column()
                        .gap(px(2.))
                        .child(note(item.source, t).text_color(t.text_secondary))
                        .child(self.suggestion_row(i, true, t, cx)),
                );
            }
        }
        let review = &self.assistant.local_review;
        let mut shown = 0;
        for (group, title) in [(1, "需先备份"), (0, "单文件复核"), (2, "按本地规则复核")]
        {
            let rows: Vec<_> = review
                .iter()
                .copied()
                .filter(|&i| {
                    let item = &self.cleanup_items[i];
                    group
                        == if item.manual_file() {
                            0
                        } else if item.action == CleanupActionKind::BackupAndClean {
                            1
                        } else {
                            2
                        }
                })
                .collect();
            if rows.is_empty() {
                continue;
            }
            let bytes = rows.iter().map(|&i| self.cleanup_items[i].bytes).sum();
            body = body.child(
                heading(
                    format!("{title} · {} 项 · {}", rows.len(), format_bytes(bytes)),
                    t,
                )
                .text_color(t.warning),
            );
            if group == 0 {
                body = body.child(note(
                    "按文件类型、时间和大小筛选。逐项选入回收站清单，不计入直接释放。",
                    t,
                ));
            }
            for &i in rows.iter().take(3) {
                let item = &self.cleanup_items[i];
                if self.ai_manual.contains(&item.node) {
                    body = body.child(
                        note("模型与本地规则有分歧，已关闭快捷清理。", t).text_color(t.warning),
                    );
                } else if let Some(reason) = self
                    .assistant
                    .current
                    .as_ref()
                    .and_then(|r| r.review_condition(item))
                {
                    body = body.child(note(format!("AI 复核 · {reason}"), t).text_color(t.accent));
                }
                body = body.child(self.suggestion_row(i, false, t, cx));
                shown += 1;
            }
        }
        if review.len() > shown {
            body = body.child(btn(
                "all-review",
                "查看本次全部复核项 →",
                t,
                cx,
                |a, _| {
                    a.ai_only = true;
                    a.low_only = false;
                    a.center(CleanupPage::Suggestions);
                },
            ));
        }
        if (!quick.is_empty() || !review.is_empty())
            && self.cleanup_items.iter().any(|i| i.selected)
        {
            body = body.child(
                btn(
                    "report-pending",
                    "核对全部待清理 →",
                    t,
                    cx,
                    |a, _| a.center(CleanupPage::Pending),
                )
                .text_color(t.accent),
            );
        }
        body
    }

    pub(super) fn diagnosis_sources(
        &self,
        proof: &Evidence,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(tree) = &self.tree else {
            return column();
        };
        let mut body = column().child(heading(
            if proof.growth {
                "增长来源 · 快照对比"
            } else {
                "占用来源 · 本地扫描"
            },
            t,
        ));
        if let Some(seconds) = proof.elapsed {
            body = body.child(note(
                format!(
                    "实际间隔 {} · 增量不等于可清理容量",
                    crate::app::trends::span(seconds)
                ),
                t,
            ));
        }
        if proof.incomplete {
            body = body
                .child(note("部分范围读取不完整，以下仅统计已读内容。", t).text_color(t.warning));
        }
        if proof.sources.is_empty() {
            return body
                .child(note(
                    if proof.growth {
                        "没有可对比的增长记录。请在同一权限下重新扫描此范围。"
                    } else {
                        "当前范围没有读到非空项目。"
                    },
                    t,
                ))
                .child(btn("diagnosis-scan", "重新扫描", t, cx, |a, _| {
                    a.rescan()
                }));
        }
        let empty = self.ai_matches.is_empty()
            && self.assistant.local_review.is_empty()
            && self.assistant.dismissed.is_empty();
        let stats = proof.stats;
        let mut reasons = Vec::new();
        for (count, label) in [
            (stats.redline.count, "系统或个人保护"),
            (stats.unavailable.count, "读取不完整"),
            (stats.below_threshold.count, "小于 1 MB"),
            (stats.root_only.count, "限专用工具"),
            (stats.age_or_type.count, "时间或类型不符"),
            (proof.excluded, "保护或忽略"),
            (proof.restricted, "保留条件或范围"),
            (self.assistant.filtered, "当前选择限制"),
            (proof.omitted + stats.truncated.count, "超出上限"),
        ] {
            if count > 0 {
                reasons.push(format!("{label} {count}"));
            }
        }
        if empty && stats.no_rule.bytes > 0 {
            body = body.child(note(
                format!(
                    "{} 未匹配目录清理规则，已另查单文件。",
                    format_bytes(stats.no_rule.bytes)
                ),
                t,
            ));
        }
        if empty && !reasons.is_empty() {
            body = body.child(note(format!("已跳过 · {}", reasons.join(" · ")), t));
        }
        let summary = proof.anonymous_summary(
            self.ai_matches.len(),
            self.assistant.local_review.len(),
            self.assistant
                .local_review
                .iter()
                .filter(|&&idx| self.ai_manual.contains(&self.cleanup_items[idx].node))
                .count(),
            self.assistant.filtered,
        );
        let preview = summary.clone();
        body = body.child(
            btn(
                "copy-checks",
                "复制脱敏筛选统计",
                t,
                cx,
                move |a, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(summary.clone()));
                    a.set_notice("已复制统计，不含路径、文件名或对话");
                },
            )
            .tooltip(tooltip(preview, t)),
        );
        if proof.restricted > 0 || self.assistant.filtered > 0 {
            body = body.child(btn(
                "edit-constraints",
                "查看保留条件",
                t,
                cx,
                |a, _| a.show_local_plan(),
            ));
        }
        for source in &proof.sources {
            let id = source.node;
            let node = &tree.nodes[id as usize];
            let path = tree.path_of(id);
            let full = path.display().to_string();
            let mut item = card(t)
                .child(
                    row()
                        .flex_nowrap()
                        .child(
                            btn(
                                format!("source-{id}"),
                                node.name().to_owned(),
                                t,
                                cx,
                                move |a, _| a.locate_node(id),
                            )
                            .text_color(t.accent)
                            .flex_1()
                            .tooltip(tooltip(full.clone(), t)),
                        )
                        .child(heading(
                            source.delta.map_or_else(
                                || format_bytes(source.bytes),
                                |delta| format!("+{}", format_bytes(delta.unsigned_abs())),
                            ),
                            t,
                        )),
                )
                .child(label(full, t).text_ellipsis_middle());
            let registered = self
                .insights
                .inventory
                .as_ref()
                .and_then(|inv| inv.locations.installed.iter().find(|(node, _)| *node == id))
                .map(|(_, name)| name);
            if let Some(owner) = source.owner.as_ref().or(registered) {
                item = item.child(note(format!("归属：{owner}"), t));
            }
            if registered.is_some()
                || matches!(node.lname(), "program files" | "program files (x86)")
            {
                item = item.child(btn(
                    format!("manage-apps-{id}"),
                    "打开 Windows 已安装的应用",
                    t,
                    cx,
                    |a, _| a.manage_apps(),
                ));
            }
            if let Some(delta) = source.delta {
                item = item.child(note(
                    format!(
                        "{} → {}",
                        format_bytes(source.bytes.saturating_sub(delta.unsigned_abs())),
                        format_bytes(source.bytes)
                    ),
                    t,
                ));
                if source.recent > 0 {
                    item = item.child(note(
                        format!("期间新建或修改的现存文件占 {}", format_bytes(source.recent)),
                        t,
                    ));
                }
            }
            if let Some(reason) = check_hard_redline(&path) {
                item = item.child(note(format!("保留 · {reason}"), t));
            } else if self.blocked(&path) {
                item = item.child(note("包含保护或忽略范围，保留。", t));
            } else if node.is_dir() {
                if !proof
                    .candidates
                    .iter()
                    .any(|c| tree.subtree(id).contains(&c.node))
                {
                    item = item.child(note(source.decision(), t).text_color(t.text));
                }
                item = item.child(note(
                    format!(
                        "{} 个文件 · 按扩展名统计",
                        format_count(source.files.into())
                    ),
                    t,
                ));
                for &(name, bytes, count) in &source.categories {
                    item = item
                        .child(
                            row()
                                .justify_between()
                                .child(label(
                                    format!("{name} · {} 个", format_count(count.into())),
                                    t,
                                ))
                                .child(label(format_bytes(bytes), t)),
                        )
                        .child(meter(
                            bytes as f32 / source.bytes.max(1) as f32,
                            t.accent,
                            t,
                        ));
                }
                if let Some(file) = source.largest {
                    let n = &tree.nodes[file as usize];
                    let file_path = tree.path_of(file);
                    item = item.child(
                        btn(
                            format!("source-large-{id}"),
                            format!("最大文件 · {} · {}", format_bytes(n.alloc), n.name()),
                            t,
                            cx,
                            move |a, _| a.locate_node(file),
                        )
                        .text_ellipsis_middle()
                        .tooltip(tooltip(file_path.display().to_string(), t)),
                    );
                }
                if source.same_size > 0 {
                    item = item.child(note(
                        format!(
                            "{} 个 ≥{} 文件存在同大小项，未计为重复。",
                            format_count(source.same_size.into()),
                            if source.small_files { "64 KB" } else { "1 MB" }
                        ),
                        t,
                    ));
                }
                let mut tools = row().child(btn(
                    format!("rank-scope-{id}"),
                    "查看大文件",
                    t,
                    cx,
                    move |a, _| a.inspect_files(id, false),
                ));
                if self.dup_scope == Some(id) && self.active_dupes.is_none() {
                    let bytes = self.dup_groups.iter().map(|g| g.wasted_bytes()).sum();
                    tools = tools.child(btn(
                        format!("checked-{id}"),
                        format!(
                            "查重结果 · {} 组 · {}",
                            self.dup_groups.len(),
                            format_bytes(bytes)
                        ),
                        t,
                        cx,
                        move |a, _| {
                            a.navigate_to(id);
                            a.tab = MainTab::Dupes;
                        },
                    ));
                } else if self.active_dupes.is_none()
                    && (source.same_size > 0 || empty && source.files > 1)
                {
                    tools = tools.child(
                        btn(
                            format!("dup-scope-{id}"),
                            "比对重复文件",
                            t,
                            cx,
                            move |a, _| a.inspect_files(id, true),
                        )
                        .text_color(t.accent),
                    );
                }
                item = item.child(tools);
            } else if empty {
                item = item.child(note("独立文件 · 不按缓存处理。", t)).child(btn(
                    format!("file-location-{id}"),
                    "打开文件位置",
                    t,
                    cx,
                    move |a, _| a.ctx_open_folder(id),
                ));
            }
            body = body.child(item);
        }
        body
    }
}
