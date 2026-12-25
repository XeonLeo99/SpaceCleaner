//! Present measured data and actions separately from the model's prose.
use super::*;
use crate::app::assistant::evidence::Evidence;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReviewGroup {
    Rebuild,
    Download,
    File,
    Other,
    Transfer,
}

impl ReviewGroup {
    fn of(item: &crate::app::SelectableCleanupItem) -> Self {
        match item.action {
            CleanupActionKind::PurgeBuildCache if item.rebuildable() => Self::Rebuild,
            CleanupActionKind::PurgeBuildCache => Self::Download,
            CleanupActionKind::MoveAndJunction | CleanupActionKind::BackupAndClean => {
                Self::Transfer
            }
            _ if item.manual_file() => Self::File,
            _ => Self::Other,
        }
    }
}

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
                        .child(self.suggestion_row(i, t, cx)),
                );
            }
        }
        let review = &self.assistant.local_review;
        let mut shown = 0;
        use ReviewGroup::*;
        for (group, title) in [
            (Rebuild, "可重建缓存"),
            (Download, "需要重新下载"),
            (File, "文件整理"),
            (Other, "其他建议"),
            (Transfer, "转存到其他盘"),
        ] {
            let rows: Vec<_> = review
                .iter()
                .copied()
                .filter(|&i| ReviewGroup::of(&self.cleanup_items[i]) == group)
                .collect();
            if rows.is_empty() {
                continue;
            }
            let bytes = rows.iter().map(|&i| self.cleanup_items[i].bytes).sum();
            let caption = if group == Rebuild {
                format!("{title} · 预计腾出 {}", format_bytes(bytes))
            } else {
                format!("{title} · {} 项 · {}", rows.len(), format_bytes(bytes))
            };
            body = body.child(heading(caption, t).text_color(if group == Rebuild {
                t.accent
            } else {
                t.text
            }));
            if group == Rebuild {
                let owners = rows
                    .iter()
                    .map(|&i| self.cleanup_items[i].software.as_str())
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join("、");
                body = body.child(note(
                    format!(
                        "等编译结束就能清掉这 {} 项。下次编译时 {owners} 会重新生成，速度会慢一些。",
                        rows.len()
                    ),
                    t,
                ));
                if rows.len() > 1 {
                    body = body.child(note("确认后永久清除，不留备份。下载的包要另选。", t));
                    let mut controls = row();
                    if !self.scans.restored {
                        controls = controls.child(primary(
                            btn(
                                "clean-rebuildable",
                                "一键清理可重建缓存…",
                                t,
                                cx,
                                |a, _| a.review_rebuildable(),
                            ),
                            t,
                        ));
                    }
                    body = body.child(controls.child(ghost(
                        "see-rebuildable",
                        if self.assistant.show_build_items {
                            "收起明细"
                        } else {
                            "逐项查看"
                        },
                        t,
                        cx,
                        |a, _| a.assistant.show_build_items = !a.assistant.show_build_items,
                    )));
                    if !self.assistant.show_build_items {
                        shown += rows.len();
                        continue;
                    }
                }
            } else if group == Transfer {
                body = body.child(note("原盘能腾出空间，但其他盘会增加同等占用。", t));
            } else if group == File {
                body = body.child(note("移入回收站后，清空回收站才会腾出空间。", t));
            }
            let limit = if group == Rebuild { rows.len() } else { 3 };
            for &i in rows.iter().take(limit) {
                let item = &self.cleanup_items[i];
                if self.ai_manual.contains(&item.node) {
                    body = body.child(
                        note("模型与本地规则有分歧，已关闭快捷清理。", t).text_color(t.warning),
                    );
                }
                body = body.child(self.suggestion_row(i, t, cx));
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
                .child(link_btn("diagnosis-scan", "重新扫描", t, cx, |a, _| {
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
            row().child(
                ghost(
                    "copy-checks",
                    "复制脱敏筛选统计",
                    t,
                    cx,
                    move |a, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(summary.clone()));
                        a.set_notice("已复制统计，不含路径、文件名或对话");
                    },
                )
                .px(px(6.))
                .text_color(t.text_tertiary)
                .tooltip(tooltip(preview, t)),
            ),
        );
        if proof.restricted > 0 || self.assistant.filtered > 0 {
            body = body.child(link_btn(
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
                        .gap(px(7.))
                        .child(icons::node_icon(
                            node.lname(),
                            node.is_dir(),
                            check_hard_redline(&path).is_some(),
                            false,
                            t,
                        ))
                        .child(
                            ghost(
                                format!("source-{id}"),
                                node.name().to_owned(),
                                t,
                                cx,
                                move |a, _| a.locate_node(id),
                            )
                            .px(px(2.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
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
                item = item.child(link_btn(
                    format!("manage-apps-{id}"),
                    "打开 Windows 已安装的应用 →",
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
                        row()
                            .flex_nowrap()
                            .child(
                                link_btn(
                                    format!("source-large-{id}"),
                                    format!("最大文件 · {} · {}", format_bytes(n.alloc), n.name()),
                                    t,
                                    cx,
                                    move |a, _| a.locate_node(file),
                                )
                                .flex_1()
                                .text_ellipsis_middle()
                                .tooltip(tooltip(file_path.display().to_string(), t)),
                            )
                            .when(
                                !self.scans.restored
                                    && !self.blocked(&file_path)
                                    && check_hard_redline(&file_path).is_none()
                                    && self.report_recyclable(file),
                                |r| {
                                    r.child(
                                        ghost(
                                            format!("source-large-del-{id}"),
                                            "移入回收站…",
                                            t,
                                            cx,
                                            move |a, _| a.review_manual_node(file),
                                        )
                                        .text_color(t.danger),
                                    )
                                },
                            ),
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
                let mut tools = row().gap(px(2.)).child(ghost(
                    format!("rank-scope-{id}"),
                    "查看大文件",
                    t,
                    cx,
                    move |a, _| a.inspect_files(id, false),
                ));
                if self.dup_scope == Some(id) && self.active_dupes.is_none() {
                    let bytes = self.dup_groups.iter().map(|g| g.wasted_bytes()).sum();
                    tools = tools.child(link_btn(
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
                    tools = tools.child(link_btn(
                        format!("dup-scope-{id}"),
                        "比对重复文件",
                        t,
                        cx,
                        move |a, _| a.inspect_files(id, true),
                    ));
                }
                item = item.child(tools);
            } else if empty {
                item = item.child(note("独立文件 · 不按缓存处理。", t)).child(
                    row()
                        .child(ghost(
                            format!("file-location-{id}"),
                            "打开文件位置",
                            t,
                            cx,
                            move |a, _| a.ctx_open_folder(id),
                        ))
                        .when(!self.scans.restored && self.report_recyclable(id), |r| {
                            r.child(
                                btn(
                                    format!("file-recycle-{id}"),
                                    "移入回收站…",
                                    t,
                                    cx,
                                    move |a, _| a.review_manual_node(id),
                                )
                                .text_color(t.danger),
                            )
                        }),
                );
            }
            body = body.child(item);
        }
        body
    }
}
