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
                                        format!("📌 最新 · 共 {} 份", dup.count),
                                    )
                                } else {
                                    (
                                        t.warning_soft,
                                        t.warning,
                                        format!("♻ 疑似重复（{} 份之一）", dup.count),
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
                        "{}{}同组共 {} 份 · 当前最新（其余可省 {}）",
                        age.unwrap_or(""),
                        if age.is_some() { " · " } else { "" },
                        dup.count,
                        format_bytes(dup.extra_bytes)
                    ),
                    (Some(dup), age) => format!(
                        "{}{}同组共 {} 份（保留最新可省 {}）· {}",
                        age.unwrap_or(""),
                        if age.is_some() { " · " } else { "" },
                        dup.count,
                        format_bytes(dup.extra_bytes),
                        item.side_effect
                    ),
                    (None, Some(age)) => format!("{age} · {}", item.side_effect),
                    (None, None) => item.side_effect.clone(),
                },
                t,
            ))
            .child(
                note(
                    format!("{} · {}", item.source, action_label(item.action)),
                    t,
                )
                .text_color(t.accent),
            );
        if self.ai_manual.contains(&item.node) {
            item_row = item_row
                .child(note("模型与本地规则有分歧，已关闭快捷清理。", t).text_color(t.warning));
        }
        let mut buttons = row().gap(px(4.)).child(ghost(
            format!("clean-open-{idx}"),
            "定位",
            t,
            cx,
            move |_, _| {
                let _ = open_in_explorer(&path);
            },
        ));
        if !locked {
            let p = PathBuf::from(&item.path);
            buttons = buttons.child(ghost(
                format!("ignore-{idx}"),
                "忽略",
                t,
                cx,
                move |a, _| a.exclude_path(p.clone(), false),
            ));
            if !pending && self.ai_only {
                buttons = buttons.child(ghost(
                    format!("keep-review-{idx}"),
                    "本次保留",
                    t,
                    cx,
                    move |a, _| a.dismiss_finding(idx),
                ));
            }
            if !pending {
                buttons = buttons.child(self.direct_button(idx, t, cx));
                if !self.scans.restored
                    && item.action != CleanupActionKind::MoveAndJunction
                    && self.can_junction_relocate(item.node)
                {
                    let j_node = item.node;
                    let j_btn = btn(
                        format!("junction-item-{idx}"),
                        "🔗 迁至他盘+软链接…",
                        t,
                        cx,
                        move |a, _| a.review_junction_node(j_node),
                    )
                    .text_color(t.accent);
                    buttons = buttons.child(if suggest_junction {
                        primary(j_btn, t)
                    } else {
                        j_btn
                    });
                }
            }
            if pending || !self.ai_only {
                buttons = buttons.child(Self::pending_button(
                    format!("select-{idx}"),
                    item.selected,
                    t,
                    cx,
                    move |a| a.toggle_pending(idx),
                ));
            }
        }
        item_row.child(buttons)
    }

    pub(super) fn render_suggestions_and_pending(
        &self,
        mut pane: Stateful<Div>,
        pending: bool,
        locked: bool,
        count: usize,
        total: u64,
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
            let summary = if self.dup_only {
                format!(
                    "♻ 疑似重复缓存与文件副本 · {} 组 · 保留最新可省 {}",
                    dup_clusters,
                    format_bytes(dup_extra_bytes)
                )
            } else if self.ai_only {
                format!(
                    "✦ AI 推荐与复核筛选 · 快捷安全 {} 项 · 人工复核 {} 项",
                    self.ai_matches.len(),
                    self.assistant.local_review.len()
                )
            } else if dup_clusters > 0 {
                format!(
                    "候选 {} 项 · 含 {dup_clusters} 组疑似重复（可省 {}）· 受保护 {} 处",
                    self.cleanup_items.len(),
                    format_bytes(dup_extra_bytes),
                    self.protected_count
                )
            } else {
                format!(
                    "候选 {} 项 · 受保护 {} 处",
                    self.cleanup_items.len(),
                    self.protected_count
                )
            };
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
                let ai_junction_count = self
                    .assistant
                    .current
                    .as_ref()
                    .filter(|r| !r.local_only)
                    .map_or(0, |r| {
                        r.hits
                            .iter()
                            .filter(|h| h.action == "move_junction")
                            .count()
                    });
                let has_ai_report = self
                    .assistant
                    .current
                    .as_ref()
                    .is_some_and(|r| !r.local_only && !r.answer.trim().is_empty());

                let mut hero = card(t)
                    .shadow(pill_shadow(t))
                    .border_color(t.border_strong)
                    .child(
                        row()
                            .justify_between()
                            .child(heading("智能一键体检 · AI 安全清理", t))
                            .child(
                                label(
                                    if safe_bytes > 0 {
                                        format!(
                                            "可安全勾选 {} 项 · {}",
                                            safe_items.len(),
                                            format_bytes(safe_bytes)
                                        )
                                    } else {
                                        format!("共 {} 项待核对", self.cleanup_items.len())
                                    },
                                    t,
                                )
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(if safe_bytes > 0 {
                                    t.success
                                } else {
                                    t.text_secondary
                                }),
                            ),
                    )
                    .child(note(
                        "传统电脑管家分类一键勾选 + AI 深度研判与跨盘软链接建议：系统红线永不误删，执行前统一弹窗二次确认。",
                        t,
                    ));

                if has_ai_report || ai_safe_count > 0 || ai_junction_count > 0 {
                    let mut ai_status = vec![];
                    if ai_safe_count > 0 {
                        ai_status.push(format!("安全推荐 {ai_safe_count} 项"));
                    }
                    if ai_junction_count > 0 {
                        ai_status.push(format!("软链接迁移建议 {ai_junction_count} 项"));
                    }
                    if !self.assistant.local_review.is_empty() {
                        ai_status.push(format!("待复核 {} 项", self.assistant.local_review.len()));
                    }
                    let summary_line = if ai_status.is_empty() {
                        "✦ AI 深度体检结论已更新至右侧解读面板与下方条目标注".into()
                    } else {
                        format!("✦ AI 深度体检结论已更新：{}", ai_status.join(" · "))
                    };
                    let mut ai_bar = row()
                        .justify_between()
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.accent_soft)
                        .child(note(summary_line, t).text_color(t.accent))
                        .child(
                            row()
                                .gap(px(4.))
                                .when(!locked && ai_safe_count > 0, |r| {
                                    r.child(
                                        btn(
                                            "adopt-ai-recs",
                                            "一键采纳 AI 推荐",
                                            t,
                                            cx,
                                            |a, _| a.adopt_ai_recommendations(),
                                        )
                                        .text_color(t.accent),
                                    )
                                })
                                .child(link_btn(
                                    "smart-view-ai",
                                    "展开右侧 AI 解读 →",
                                    t,
                                    cx,
                                    |a, _| {
                                        a.show_inspector = true;
                                        a.insights.dialogue.open = false;
                                        if a.analysis_target.is_some()
                                            && a.assistant.current.is_some()
                                        {
                                            a.assistant.history_open = false;
                                            a.show_result = true;
                                            a.assistant.expanded = true;
                                        } else if !a.assistant.history.is_empty() {
                                            a.open_report(0);
                                        } else {
                                            a.assistant.history_open = false;
                                            a.ai_smart_clean();
                                        }
                                    },
                                )),
                        );
                    if self.ai_progress.is_some() {
                        ai_bar = ai_bar.child(label("AI 分析更新中…", t).text_color(t.accent));
                    }
                    hero = hero.child(ai_bar);
                }
                if dup_clusters > 0 && !locked {
                    let dup_bar = row()
                        .justify_between()
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.warning_soft)
                        .child(
                            note(
                                format!(
                                    "♻ 自动识别 {dup_clusters} 组疑似重复缓存/副本 · 保留每组最新可省 {}",
                                    format_bytes(dup_extra_bytes)
                                ),
                                t,
                            )
                            .text_color(t.warning),
                        )
                        .child(
                            row()
                                .gap(px(4.))
                                .child(
                                    btn(
                                        "pick-dup-extras",
                                        "一键勾选旧重复副本",
                                        t,
                                        cx,
                                        |a, _| a.select_duplicate_extras(None),
                                    )
                                    .text_color(t.warning),
                                )
                                .child(ghost(
                                    "filter-dup-banner",
                                    if self.dup_only {
                                        "返回全部分类"
                                    } else {
                                        "只看重复项 →"
                                    },
                                    t,
                                    cx,
                                    |a, _| {
                                        a.dup_only = !a.dup_only;
                                        a.ai_only = false;
                                        a.low_only = false;
                                    },
                                )),
                        );
                    hero = hero.child(dup_bar);
                }
                if !locked {
                    let mut actions = row().gap(px(6.));
                    if count > 0 && !self.scans.restored {
                        actions = actions.child(primary(
                            btn(
                                "smart-clean-now",
                                format!("立即一键清理 ({count} 项 · {})…", format_bytes(total)),
                                t,
                                cx,
                                |a, _| a.review(None),
                            ),
                            t,
                        ));
                    }
                    if !safe_items.is_empty() {
                        actions = actions.child(
                            btn("smart-pick-safe", "一键勾选低风险", t, cx, |a, _| {
                                a.select_safe_preset()
                            })
                            .when(count == 0, |b| primary(b, t)),
                        );
                    }
                    actions = actions.child(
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
                    if count > 0 {
                        actions = actions.child(ghost(
                            "smart-clear-pick",
                            "清空已选",
                            t,
                            cx,
                            |a, _| a.clear_pending_selection(),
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
            let toolbar = row().justify_between().child(note(summary, t)).child(
                row()
                    .gap(px(4.))
                    .when(
                        !self.ai_only && !self.dup_only && !self.cleanup_items.is_empty(),
                        |r| {
                            r.child(ghost(
                                "toggle-all-groups",
                                if all_open {
                                    "▾ 全部收起"
                                } else {
                                    "▸ 展开全部明细"
                                },
                                t,
                                cx,
                                move |a, _| a.set_all_clean_groups_open(!all_open),
                            ))
                        },
                    )
                    .when(dup_clusters > 0, |r| {
                        r.child(
                            ghost(
                                "dup-only-filter",
                                if self.dup_only {
                                    "✓ 只看疑似重复"
                                } else {
                                    "只看疑似重复"
                                },
                                t,
                                cx,
                                |a, _| {
                                    a.dup_only = !a.dup_only;
                                    a.ai_only = false;
                                    a.low_only = false;
                                    a.set_notice(if a.dup_only {
                                        "已筛选：只显示疑似重复的多份缓存与副本"
                                    } else {
                                        "已显示全部分类"
                                    });
                                },
                            )
                            .when(self.dup_only, |el| {
                                el.bg(t.warning_soft).text_color(t.warning)
                            }),
                        )
                    })
                    .when(
                        self.assistant.current.is_some() && !self.cleanup_items.is_empty(),
                        |r| {
                            r.child(
                                ghost(
                                    "ai-only-filter",
                                    if self.ai_only {
                                        "✓ 仅看 AI 推荐"
                                    } else {
                                        "仅看 AI 推荐"
                                    },
                                    t,
                                    cx,
                                    |a, _| {
                                        a.ai_only = !a.ai_only;
                                        a.dup_only = false;
                                        a.set_notice(if a.ai_only {
                                            "已筛选：仅显示 AI 核验与推荐项"
                                        } else {
                                            "已切回全部分类手风琴视图"
                                        });
                                    },
                                )
                                .when(self.ai_only, |el| el.bg(t.accent_soft).text_color(t.accent)),
                            )
                        },
                    )
                    .child(
                        ghost(
                            "low-only",
                            if self.low_only {
                                "✓ 只看低风险"
                            } else {
                                "只看低风险"
                            },
                            t,
                            cx,
                            |a, _| {
                                a.low_only = !a.low_only;
                                a.ai_only = false;
                                a.dup_only = false;
                                a.set_notice(if a.low_only {
                                    "已筛选：只显示低风险安全清理项"
                                } else {
                                    "已显示全部分类"
                                });
                            },
                        )
                        .when(self.low_only, |el| {
                            el.bg(t.accent_soft).text_color(t.accent)
                        }),
                    ),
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
                let (g_count, g_bytes, sel_count, sel_bytes) = if self.low_only {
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
                                            label(
                                                format!(
                                                    "已选 {sel_count} 项 ({})",
                                                    format_bytes(sel_bytes)
                                                ),
                                                t,
                                            )
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(5.))
                                            .bg(t.accent_soft)
                                            .text_color(t.accent),
                                        )
                                    })
                                    .when(g_dup_clusters > 0, |r| {
                                        r.child(
                                            label(
                                                format!(
                                                    "♻ {g_dup_clusters} 组疑似重复 · 可省 {}",
                                                    format_bytes(g_dup_extra)
                                                ),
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
                                btn(
                                    format!("dedup-group-{g_idx}"),
                                    "去重勾选",
                                    t,
                                    cx,
                                    move |a, _| a.select_duplicate_extras(Some(group)),
                                )
                                .text_color(t.warning),
                            )
                        })
                        .child(
                            btn(
                                format!("toggle-group-{g_idx}"),
                                if all_picked {
                                    "✓ 已全选"
                                } else if sel_count > 0 {
                                    "补全勾选"
                                } else {
                                    "勾选此类"
                                },
                                t,
                                cx,
                                move |a, _| a.toggle_clean_group(group),
                            )
                            .when(all_picked, |b| primary(b, t)),
                        )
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
