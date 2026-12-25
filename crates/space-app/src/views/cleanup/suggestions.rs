use super::*;
use crate::app::smart_clean::{CleanGroup, SuspectedDuplicateInfo, compute_suspected_duplicates};

impl SpaceCleanerApp {
    fn cleanup_item_row(
        &self,
        idx: usize,
        dup_info: Option<&SuspectedDuplicateInfo>,
        pending: bool,
        locked: bool,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let item = &self.cleanup_items[idx];
        let path = PathBuf::from(&item.path);
        let dark = t.mode == ThemeMode::Dark;
        let selected_bg = t.accent.opacity(if dark { 0.20 } else { 0.10 });
        let hover_bg = if item.selected {
            selected_bg
        } else {
            t.text.opacity(if dark { 0.045 } else { 0.028 })
        };
        let ai_hint = self.ai_recommendation(item);
        let suggest_junction = ai_hint.is_some_and(|(msg, _)| msg.contains("软链接"));
        let modified_hint = (item.modified > 0)
            .then(|| format!("修改于 {}", crate::views::inspector::age(item.modified)));
        let mut item_row = column()
            .id(SharedString::from(format!("clean-row-{idx}")))
            .relative()
            .w_full()
            .gap(px(t.spacing))
            .px(px(14.))
            .py(px(10.))
            .bg(if item.selected {
                selected_bg
            } else {
                gpui::rgba(0)
            })
            .hover(move |s| s.bg(hover_bg))
            .when(item.selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(6.))
                        .bottom(px(6.))
                        .w(px(3.))
                        .rounded_r(px(3.))
                        .bg(t.accent),
                )
            })
            .child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.))
                            .child(badge(item.tier, t))
                            .when_some(dup_info, |r, dup| {
                                let (bg, fg, tag) = if dup.is_newest {
                                    (
                                        t.accent_soft,
                                        t.accent,
                                        format!("📌 最新 · 共{}份", dup.count),
                                    )
                                } else {
                                    (
                                        t.warning_soft,
                                        t.warning,
                                        format!("♻ 重复 · {}份之一", dup.count),
                                    )
                                };
                                r.child(
                                    label(tag, t)
                                        .flex_shrink_0()
                                        .px(px(6.))
                                        .py(px(1.5))
                                        .rounded(px(5.))
                                        .bg(bg)
                                        .text_color(fg),
                                )
                            })
                            .when_some(ai_hint, |r, (tag, positive)| {
                                r.child(
                                    label(tag, t)
                                        .flex_shrink_0()
                                        .px(px(6.))
                                        .py(px(1.5))
                                        .rounded(px(5.))
                                        .bg(if positive {
                                            t.accent_soft
                                        } else {
                                            t.warning_soft
                                        })
                                        .text_color(if positive { t.accent } else { t.warning }),
                                )
                            })
                            .child(heading(item.title.clone(), t).truncate()),
                    )
                    .child(
                        label(format_bytes(item.bytes), t)
                            .flex_shrink_0()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if item.selected { t.accent } else { t.text }),
                    ),
            )
            .child(
                label(item.path.clone(), t)
                    .text_ellipsis_middle()
                    .id(SharedString::from(format!("full-path-{idx}")))
                    .tooltip(tooltip(item.path.clone(), t)),
            )
            .child(note(
                match (dup_info, modified_hint.as_deref()) {
                    (Some(dup), age) if dup.is_newest => format!(
                        "{}{}当前最新建议保留（同组其余可省 {}）",
                        age.unwrap_or(""),
                        if age.is_some() { " · " } else { "" },
                        format_bytes(dup.extra_bytes)
                    ),
                    (Some(_), Some(age)) => format!("{age} · {}", item.side_effect),
                    (None, Some(age)) => format!("{age} · {}", item.side_effect),
                    (_, None) => item.side_effect.clone(),
                },
                t,
            ));
        if self.ai_manual.contains(&item.node) {
            item_row = item_row
                .child(note("模型与本地规则有分歧，请人工核对后再操作。", t).text_color(t.warning));
        }
        let mut left_actions = row().gap(px(2.)).child(ghost(
            format!("clean-open-{idx}"),
            "定位",
            t,
            cx,
            move |_, _| {
                let _ = open_in_explorer(&path);
            },
        ));
        let mut right_actions = row().gap(px(4.));
        if !locked {
            let p = PathBuf::from(&item.path);
            left_actions = left_actions.child(ghost(
                format!("ignore-{idx}"),
                "忽略",
                t,
                cx,
                move |a, _| a.exclude_path(p.clone(), false),
            ));
            if !pending && self.ai_only {
                left_actions = left_actions.child(ghost(
                    format!("keep-review-{idx}"),
                    "保留",
                    t,
                    cx,
                    move |a, _| a.dismiss_finding(idx),
                ));
            }
            if !pending {
                if !self.scans.restored
                    && item.action != CleanupActionKind::MoveAndJunction
                    && self.can_junction_relocate(item.node)
                {
                    let j_node = item.node;
                    let j_btn = ghost(
                        format!("junction-item-{idx}"),
                        "🔗 迁至他盘",
                        t,
                        cx,
                        move |a, _| a.review_junction_node(j_node),
                    )
                    .text_color(t.accent)
                    .tooltip(tooltip(
                        "跨盘迁移并建软链接（彻底释放当前盘且防回写）".into(),
                        t,
                    ));
                    left_actions = left_actions.child(if suggest_junction {
                        j_btn.bg(t.accent_soft)
                    } else {
                        j_btn
                    });
                }
                let refresh = self.scans.restored;
                let direct_title = if refresh {
                    "刷新后处理"
                } else {
                    match item.action {
                        CleanupActionKind::PurgeBuildCache => "单独清除…",
                        CleanupActionKind::BackupAndClean => "转存他盘…",
                        CleanupActionKind::MoveAndJunction => "迁移软链接…",
                        CleanupActionKind::Official(_) => "执行清理…",
                        CleanupActionKind::RecycleBin | CleanupActionKind::RecycleContents => {
                            "移入回收站…"
                        }
                    }
                };
                right_actions = right_actions.child(
                    btn(
                        format!("clean-now-{idx}"),
                        direct_title,
                        t,
                        cx,
                        move |a, _| {
                            a.context_menu = None;
                            if refresh {
                                a.rescan()
                            } else {
                                a.review_by_index(idx)
                            }
                        },
                    )
                    .tooltip(tooltip(action_label(item.action).into(), t)),
                );
            }
            if pending || !self.ai_only {
                right_actions = right_actions.child(Self::pending_button(
                    format!("select-{idx}"),
                    item.selected,
                    t,
                    cx,
                    move |a| a.toggle_pending(idx),
                ));
            }
        }
        item_row.child(
            row()
                .flex_nowrap()
                .justify_between()
                .child(left_actions)
                .child(right_actions),
        )
    }

    pub(super) fn render_suggestions_and_pending(
        &self,
        mut pane: Stateful<Div>,
        pending: bool,
        locked: bool,
        count: usize,
        _total: u64,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (dup_map, dup_clusters, dup_extra_bytes) =
            compute_suspected_duplicates(&self.cleanup_items);
        if self.scans.restored && pending && count > 0 {
            pane = pane.child(
                row()
                    .child(note("使用缓存结果，请在清理前刷新复核。", t))
                    .child(btn("refresh-pending", "刷新并复核", t, cx, |a, _| {
                        a.rescan()
                    })),
            );
        }
        if pending {
            if !self.insights.invalidated.is_empty() {
                pane = pane.child(
                    card(t)
                        .child(
                            note(
                                format!(
                                    "{} 项已变化、失效或受保护，已取消勾选。",
                                    self.insights.invalidated.len()
                                ),
                                t,
                            )
                            .text_color(t.warning),
                        )
                        .children(
                            self.insights
                                .invalidated
                                .iter()
                                .map(|path| label(path.clone(), t).text_ellipsis_middle()),
                        ),
                );
            }
            for (i, (scope, items)) in self.parked.iter().enumerate() {
                let path = scope.clone();
                let clear = scope.clone();
                pane = pane.child(
                    card(t)
                        .child(note(
                            format!("{} · {} 项待复核", scope.display(), items.len()),
                            t,
                        ))
                        .child(
                            row()
                                .child(btn(
                                    format!("load-{i}"),
                                    "重扫并复核",
                                    t,
                                    cx,
                                    move |a, _| a.start_scan(path.clone()),
                                ))
                                .child(btn(
                                    format!("drop-{i}"),
                                    "移除清单",
                                    t,
                                    cx,
                                    move |a, _| {
                                        a.parked.remove(&clear);
                                    },
                                )),
                        ),
                );
            }
            if let Some(tree) = &self.tree {
                pane = pane.child(note(format!("本次仅处理：{}", tree.root_path.display()), t));
            }
            if count == 0 {
                pane = pane.child(
                    card(t)
                        .child(heading("待清理队列暂无已选项目", t))
                        .child(note(
                            "刚执行的清理已就地完成并同步记录到清理历史，不会打断当前操作视角。",
                            t,
                        ))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(btn(
                                    "pending-back-suggestions",
                                    "返回清理建议",
                                    t,
                                    cx,
                                    |a, _| a.center(CleanupPage::Suggestions),
                                ))
                                .child(link_btn(
                                    "pending-view-history",
                                    "查看清理记录 →",
                                    t,
                                    cx,
                                    |a, _| a.center(CleanupPage::History),
                                )),
                        ),
                );
            }
        } else {
            if self.ai_only && !self.assistant.dismissed.is_empty() {
                pane = pane.child(btn(
                    "undo-keep-center",
                    "撤销上次保留",
                    t,
                    cx,
                    |a, _| a.restore_finding(),
                ));
            }
            let summary = format!(
                "候选 {} 项 · 受保护 {} 处",
                self.cleanup_items.len(),
                self.protected_count
            );
            if !self.cleanup_items.is_empty() {
                let safe_items: Vec<_> = self
                    .cleanup_items
                    .iter()
                    .filter(|i| i.tier == RiskTier::Tier0Safe)
                    .collect();
                let safe_bytes: u64 = safe_items.iter().map(|i| i.bytes).sum();
                let ai_safe_count = self
                    .cleanup_items
                    .iter()
                    .filter(|i| {
                        i.tier == RiskTier::Tier0Safe
                            && self.ai_matches.iter().any(|p| p == &i.path)
                    })
                    .count();
                let has_ai_report = self
                    .assistant
                    .current
                    .as_ref()
                    .is_some_and(|r| !r.local_only && !r.answer.trim().is_empty());

                let status_label = if safe_bytes > 0 {
                    format!(
                        "低风险可安全清 {} 项 · {}",
                        safe_items.len(),
                        format_bytes(safe_bytes)
                    )
                } else if dup_clusters > 0 {
                    format!(
                        "含 {} 组重复可省 {}",
                        dup_clusters,
                        format_bytes(dup_extra_bytes)
                    )
                } else {
                    format!("{} 项需人工核对", self.cleanup_items.len())
                };

                let mut hero = card(t)
                    .gap(px(8.))
                    .p(px(12.))
                    .shadow(pill_shadow(t))
                    .border_color(t.border_strong)
                    .child(
                        row()
                            .justify_between()
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(heading("智能清理", t))
                                    .child(note("系统红线永不误删 · 执行前弹窗核对", t)),
                            )
                            .child(
                                label(status_label, t)
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if safe_bytes > 0 {
                                        t.success
                                    } else if dup_clusters > 0 {
                                        t.warning
                                    } else {
                                        t.text_secondary
                                    }),
                            ),
                    );

                if !locked {
                    let mut actions = row().justify_between().w_full();
                    let mut left = row().gap(px(6.));
                    if !safe_items.is_empty() {
                        left = left.child(btn(
                            "smart-pick-safe",
                            format!("勾选低风险 ({})", safe_items.len()),
                            t,
                            cx,
                            |a, _| a.select_safe_preset(),
                        ));
                    }
                    if dup_clusters > 0 {
                        left = left.child(
                            btn(
                                "pick-dup-extras",
                                format!("一键去重 · 省 {}", format_bytes(dup_extra_bytes)),
                                t,
                                cx,
                                |a, _| a.select_duplicate_extras(None),
                            )
                            .text_color(t.warning),
                        );
                    }
                    left = left.child(
                        btn(
                            "smart-ai-audit",
                            if self.ai_progress.is_some() {
                                "✦ AI 体检中…"
                            } else {
                                "✦ AI 深度体检"
                            },
                            t,
                            cx,
                            |a, _| a.ai_smart_clean(),
                        )
                        .text_color(t.accent),
                    );
                    if ai_safe_count > 0 {
                        left = left.child(
                            btn(
                                "adopt-ai-recs",
                                format!("采纳 AI 推荐 ({ai_safe_count})"),
                                t,
                                cx,
                                |a, _| a.adopt_ai_recommendations(),
                            )
                            .text_color(t.accent),
                        );
                    }
                    actions = actions.child(left);
                    if has_ai_report {
                        let current_is_audit = self.assistant.current.as_ref().is_some_and(|r| {
                            r.is_audit || r.question.starts_with("请结合本地扫描与规则分类")
                        });
                        let panel_showing_report = self.show_inspector
                            && !self.insights.dialogue.open
                            && !self.assistant.history_open
                            && self.show_result
                            && self.assistant.expanded
                            && self.analysis_target.is_some();
                        let ai_link_label = if !panel_showing_report {
                            "展开 AI 解读 →"
                        } else if !current_is_audit {
                            "AI 深度解读建议 →"
                        } else {
                            "收起 AI 解读"
                        };
                        actions = actions.child(link_btn(
                            "smart-view-ai",
                            ai_link_label,
                            t,
                            cx,
                            move |a, _| {
                                if !panel_showing_report {
                                    a.show_inspector = true;
                                    a.insights.dialogue.open = false;
                                    a.assistant.history_open = false;
                                    if a.analysis_target.is_some() && a.assistant.current.is_some()
                                    {
                                        a.show_result = true;
                                        a.assistant.expanded = true;
                                        a.set_notice("已在右侧展开 AI 解读");
                                    } else if !a.assistant.history.is_empty() {
                                        a.open_report(0);
                                        a.assistant.expanded = true;
                                        a.set_notice("已在右侧展开最近一次 AI 报告");
                                    } else {
                                        a.ai_smart_clean();
                                    }
                                } else if !current_is_audit {
                                    a.ai_smart_clean();
                                } else {
                                    a.assistant.expanded = false;
                                    a.set_notice("已收起右侧 AI 解读");
                                }
                            },
                        ));
                    }
                    hero = hero.child(actions);
                }
                pane = pane.child(hero);
            }
            let all_open = !self.low_only
                && CleanGroup::ALL
                    .into_iter()
                    .filter(|&g| self.group_stats(g).0 > 0)
                    .all(|g| self.open_clean_groups.contains(&g));
            let mut seg = seg_track(t);
            seg = seg.child(seg_item(
                "filter-all",
                "全部",
                !self.dup_only && !self.ai_only && !self.low_only,
                t,
                cx,
                |a, _| {
                    a.dup_only = false;
                    a.ai_only = false;
                    a.low_only = false;
                },
            ));
            if dup_clusters > 0 {
                seg = seg.child(seg_item(
                    "dup-only-filter",
                    format!("重复 ({dup_clusters})"),
                    self.dup_only,
                    t,
                    cx,
                    |a, _| {
                        a.dup_only = true;
                        a.ai_only = false;
                        a.low_only = false;
                    },
                ));
            }
            if self.assistant.current.is_some() && !self.cleanup_items.is_empty() {
                seg = seg.child(seg_item(
                    "ai-only-filter",
                    "AI 推荐",
                    self.ai_only,
                    t,
                    cx,
                    |a, _| {
                        a.ai_only = true;
                        a.dup_only = false;
                        a.low_only = false;
                    },
                ));
            }
            seg = seg.child(seg_item(
                "low-only",
                "低风险",
                self.low_only,
                t,
                cx,
                |a, _| {
                    a.low_only = true;
                    a.ai_only = false;
                    a.dup_only = false;
                },
            ));
            let toolbar = row().justify_between().child(note(summary, t)).child(
                row()
                    .gap(px(6.))
                    .when(
                        !self.ai_only && !self.dup_only && !self.cleanup_items.is_empty(),
                        |r| {
                            r.child(ghost(
                                "toggle-all-groups",
                                if all_open { "▾ 收起" } else { "▸ 展开" },
                                t,
                                cx,
                                move |a, _| a.set_all_clean_groups_open(!all_open),
                            ))
                        },
                    )
                    .child(seg),
            );
            pane = pane.child(toolbar);
        }

        if self.tree.is_none() {
            let empty_card = card(t)
                .shadow(pill_shadow(t))
                .child(heading("尚未扫描任何磁盘", t))
                .child(note(
                    "点击下方任意磁盘即可开始扫描，并体验“分类一键清理 + AI 深度体检”。",
                    t,
                ));
            let mut drive_btns = row().gap(px(6.));
            for (i, d) in self.drives.iter().enumerate() {
                let diag_root = d.root.clone();
                let scan_root = d.root.clone();
                drive_btns = drive_btns
                    .child(primary(
                        btn(
                            format!("empty-ai-{i}"),
                            format!("✦ 扫描 {}: 并体检", d.letter),
                            t,
                            cx,
                            move |a, _| a.open_scope(diag_root.clone(), true),
                        ),
                        t,
                    ))
                    .child(btn(
                        format!("empty-scan-{i}"),
                        format!("仅扫描 {}:", d.letter),
                        t,
                        cx,
                        move |a, _| a.open_scope(scan_root.clone(), false),
                    ));
            }
            pane = pane.child(empty_card.child(drive_btns));
        } else if !pending
            && self.low_only
            && !self
                .cleanup_items
                .iter()
                .any(|i| i.tier == RiskTier::Tier0Safe)
            && !self.cleanup_items.is_empty()
        {
            pane = pane.child(btn(
                "review-others",
                format!("还有 {} 项可逐项复核 →", self.cleanup_items.len()),
                t,
                cx,
                |a, _| {
                    a.low_only = false;
                    a.ai_only = false;
                },
            ));
        } else if self.cleanup_items.is_empty() || pending && count == 0 {
            pane = pane.child(note(
                if pending {
                    "当前扫描范围内暂无已选项目"
                } else {
                    "未发现本地清理建议"
                },
                t,
            ));
        } else if !pending && !self.ai_only && !self.dup_only {
            let dark = t.mode == ThemeMode::Dark;
            let hdr_hover = t.text.opacity(if dark { 0.06 } else { 0.035 });
            let hdr_press = t.text.opacity(if dark { 0.11 } else { 0.07 });
            for (g_idx, group) in CleanGroup::ALL.into_iter().enumerate() {
                let mut items: Vec<(usize, &crate::app::SelectableCleanupItem)> = self
                    .cleanup_items
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| {
                        CleanGroup::of(i) == group
                            && (!self.low_only || i.tier == RiskTier::Tier0Safe)
                    })
                    .collect();
                if items.is_empty() {
                    continue;
                }
                items.sort_by_key(|&(idx, item)| {
                    if let Some(d) = dup_map.get(idx).and_then(|v| v.as_ref()) {
                        (
                            0u8,
                            std::cmp::Reverse(d.cluster_total_bytes),
                            d.cluster_id,
                            !d.is_newest,
                            std::cmp::Reverse(item.bytes),
                        )
                    } else {
                        (
                            1u8,
                            std::cmp::Reverse(item.bytes),
                            0usize,
                            false,
                            std::cmp::Reverse(item.bytes),
                        )
                    }
                });
                let (g_dup_clusters, g_dup_extra) = if self.low_only {
                    (0, 0)
                } else {
                    self.group_duplicate_stats(&dup_map, group)
                };
                let (g_count, g_bytes, sel_count, _sel_bytes) = if self.low_only {
                    let c = items.len();
                    let b: u64 = items.iter().map(|(_, i)| i.bytes).sum();
                    let sc = items.iter().filter(|(_, i)| i.selected).count();
                    let sb: u64 = items
                        .iter()
                        .filter(|(_, i)| i.selected)
                        .map(|(_, i)| i.bytes)
                        .sum();
                    (c, b, sc, sb)
                } else {
                    self.group_stats(group)
                };
                let is_open = self.low_only || self.open_clean_groups.contains(&group);
                let all_picked = sel_count == g_count && g_count > 0;

                let mut group_card = card(t)
                    .p(px(0.))
                    .gap(px(0.))
                    .shadow(pill_shadow(t))
                    .border_color(if is_open {
                        t.accent.opacity(0.42)
                    } else {
                        t.border
                    });

                let header = row()
                    .id(SharedString::from(format!("acc-group-{g_idx}")))
                    .flex_nowrap()
                    .w_full()
                    .px(px(14.))
                    .py(px(11.))
                    .gap(px(10.))
                    .bg(if is_open {
                        t.accent.opacity(if dark { 0.09 } else { 0.045 })
                    } else {
                        gpui::rgba(0)
                    })
                    .cursor_pointer()
                    .hover(move |s| s.bg(hdr_hover))
                    .active(move |s| s.bg(hdr_press))
                    .on_click(cx.listener(move |a, _, _, cx| {
                        a.toggle_clean_group_open(group);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(22.))
                            .h(px(22.))
                            .flex_shrink_0()
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(if is_open { t.accent_soft } else { t.card_muted })
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(if is_open { t.accent } else { t.text_secondary })
                            .child(if is_open { "▾" } else { "▸" }),
                    )
                    .child(
                        column()
                            .flex_1()
                            .gap(px(2.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(heading(group.title(), t))
                                    .child(label(
                                        format!("{g_count} 项 · {}", format_bytes(g_bytes)),
                                        t,
                                    ))
                                    .when(sel_count > 0, |r| {
                                        r.child(
                                            label(format!("已选 {sel_count} 项"), t)
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded(px(5.))
                                                .bg(t.accent_soft)
                                                .text_color(t.accent),
                                        )
                                    })
                                    .when(sel_count == 0 && g_dup_clusters > 0, |r| {
                                        r.child(
                                            label(
                                                format!("可去重 {}", format_bytes(g_dup_extra)),
                                                t,
                                            )
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(5.))
                                            .bg(t.warning_soft)
                                            .text_color(t.warning),
                                        )
                                    }),
                            )
                            .child(note(group.subtitle(), t)),
                    )
                    .when(!locked, |r| {
                        r.when(g_dup_clusters > 0, |r| {
                            r.child(
                                ghost(
                                    format!("dedup-group-{g_idx}"),
                                    "去重勾选",
                                    t,
                                    cx,
                                    move |a, _| a.select_duplicate_extras(Some(group)),
                                )
                                .text_color(t.warning),
                            )
                        })
                        .child(btn(
                            format!("toggle-group-{g_idx}"),
                            if all_picked {
                                "✓ 已全选"
                            } else if sel_count > 0 {
                                "补全"
                            } else {
                                "全选"
                            },
                            t,
                            cx,
                            move |a, _| a.toggle_clean_group(group),
                        ))
                    });
                group_card = group_card.child(header);
                if is_open {
                    for (idx, _) in items {
                        group_card = group_card.child(
                            self.cleanup_item_row(
                                idx,
                                dup_map.get(idx).and_then(|v| v.as_ref()),
                                pending,
                                locked,
                                t,
                                cx,
                            )
                            .border_t_1()
                            .border_color(t.border),
                        );
                    }
                }
                pane = pane.child(group_card);
            }
        } else if !pending && self.dup_only {
            let mut rows: Vec<_> = self
                .cleanup_items
                .iter()
                .enumerate()
                .filter_map(|(idx, item)| {
                    dup_map
                        .get(idx)
                        .and_then(|d| d.as_ref())
                        .map(|d| (idx, item, d))
                })
                .collect();
            rows.sort_by_key(|&(_, item, d)| {
                (
                    std::cmp::Reverse(d.cluster_total_bytes),
                    d.cluster_id,
                    !d.is_newest,
                    std::cmp::Reverse(item.bytes),
                )
            });
            if rows.is_empty() {
                pane = pane.child(note("当前未发现疑似重复的缓存或文件副本", t));
            } else {
                let mut cluster_list = group_list(t);
                let mut last_cid = None;
                for (row_i, (idx, _, d)) in rows.into_iter().enumerate() {
                    if last_cid.is_some_and(|prev| prev != d.cluster_id) {
                        pane = pane.child(cluster_list);
                        cluster_list = group_list(t);
                    }
                    let first_in_cluster = last_cid != Some(d.cluster_id);
                    last_cid = Some(d.cluster_id);
                    cluster_list = cluster_list.child(
                        self.cleanup_item_row(idx, Some(d), pending, locked, t, cx)
                            .when(!first_in_cluster && row_i > 0, |el| {
                                el.border_t_1().border_color(t.border)
                            }),
                    );
                }
                pane = pane.child(cluster_list);
            }
        } else {
            for tier in [
                RiskTier::Tier0Safe,
                RiskTier::Tier1Caution,
                RiskTier::Tier2Confirm,
            ] {
                if !pending && self.low_only && tier != RiskTier::Tier0Safe {
                    continue;
                }
                let rows: Vec<_> = self
                    .cleanup_items
                    .iter()
                    .enumerate()
                    .filter(|(idx, i)| {
                        i.tier == tier
                            && if pending {
                                i.selected
                            } else if self.low_only {
                                self.ai_matches.contains(&i.path)
                            } else {
                                self.assistant.local_review.contains(idx)
                                    || self.ai_matches.contains(&i.path)
                            }
                    })
                    .collect();
                if rows.is_empty() {
                    continue;
                }
                pane = pane.child(row().child(badge(tier, t)).child(note(
                    format!(
                        "{} 项 · 约 {}",
                        rows.len(),
                        format_bytes(rows.iter().map(|(_, i)| i.bytes).sum())
                    ),
                    t,
                )));
                let mut tier_list = group_list(t);
                for (row_i, (idx, _)) in rows.into_iter().enumerate() {
                    tier_list = tier_list.child(
                        self.cleanup_item_row(
                            idx,
                            dup_map.get(idx).and_then(|v| v.as_ref()),
                            pending,
                            locked,
                            t,
                            cx,
                        )
                        .when(row_i > 0, |el| el.border_t_1().border_color(t.border)),
                    );
                }
                pane = pane.child(tier_list);
            }
        }

        if !pending
            && !locked
            && !self.low_only
            && self.persisted.prefs.protected.is_empty()
            && !self.has_retention()
            && self.persisted.prefs.ignored.is_empty()
            && self.duplicate_guards.is_empty()
        {
            let mut commands = card(t).p(px(0.)).gap(px(0.)).child(
                row()
                    .id("official-tools-toggle")
                    .w_full()
                    .justify_between()
                    .px(px(14.))
                    .py(px(10.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.text.opacity(0.035)))
                    .on_click(cx.listener(|a, _, _, cx| {
                        a.show_official_tools = !a.show_official_tools;
                        cx.notify();
                    }))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(heading(
                                if self.show_official_tools {
                                    "▾ 独立维护工具"
                                } else {
                                    "▸ 独立维护工具"
                                },
                                t,
                            ))
                            .child(note("pip / npm / DISM（按全局默认范围执行）", t)),
                    ),
            );
            if self.show_official_tools {
                let mut btns = row().px(px(14.)).pb(px(12.)).gap(px(6.));
                for cmd in [
                    OfficialCmd::PipCachePurge,
                    OfficialCmd::NpmCacheClean,
                    OfficialCmd::DismComponentCleanup,
                ] {
                    btns = btns.child(btn(cmd.label(), cmd.label(), t, cx, move |a, _| {
                        a.confirmation = Some(Confirmation::Command(cmd))
                    }));
                }
                commands = commands.child(btns);
            }
            pane = pane.child(commands);
        }
        pane
    }
}
