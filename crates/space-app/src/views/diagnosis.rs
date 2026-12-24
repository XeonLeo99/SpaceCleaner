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
        if !review.is_empty() {
            body = body.child(
                heading(
                    format!(
                        "需先备份 · {} 项 · {}",
                        review.len(),
                        format_bytes(self.assistant.manual_bytes)
                    ),
                    t,
                )
                .text_color(t.warning),
            );
            for &i in review.iter().take(3) {
                body = body.child(self.suggestion_row(i, false, t, cx));
            }
            if review.len() > 3 {
                body = body.child(btn(
                    "all-review",
                    "查看本次所有备份项 →",
                    t,
                    cx,
                    |a, _| {
                        a.ai_only = true;
                        a.low_only = false;
                        a.center(CleanupPage::Suggestions);
                    },
                ));
            }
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
        let empty = self.ai_matches.is_empty() && self.assistant.local_review.is_empty();
        if empty && proof.excluded > 0 {
            body = body.child(note(
                format!(
                    "已排除 {} 个受保护、不完整或不符合条件的范围。",
                    proof.excluded
                ),
                t,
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
                    if empty
                        && self
                            .assistant
                            .current
                            .as_ref()
                            .is_some_and(|r| r.permits(&file_path))
                        && matches!(
                            source.categories.first().map(|row| row.0),
                            Some("压缩包和镜像" | "影音" | "日志和转储")
                        )
                        && classify_path(&file_path).is_none()
                        && !self.blocked(&file_path)
                        && space_ai::rules::eligible_node(tree, file)
                    {
                        item = item
                            .child(
                                row()
                                    .child(btn(
                                        format!("view-source-{id}"),
                                        "打开文件位置",
                                        t,
                                        cx,
                                        move |a, _| a.ctx_open_folder(file),
                                    ))
                                    .child(self.queue_button(file, &file_path, t, cx)),
                            )
                            .child(
                                note("仅针对上方单个文件 · 手动确认，未计入低风险容量", t)
                                    .text_color(t.warning),
                            );
                    }
                }
                if source.same_size > 0 {
                    item = item.child(note(
                        format!(
                            "{} 个 ≥1 MB 文件存在同大小项，未计为重复。",
                            format_count(source.same_size.into())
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
                } else if source.same_size > 0 && self.active_dupes.is_none() {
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
