use super::*;
use crate::app::SelectableCleanupItem;
use crate::app::smart_clean::{CleanGroup, SuspectedDuplicateInfo, compute_suspected_duplicates};

impl SpaceCleanerApp {
    fn item_semantic_icon(item: &SelectableCleanupItem) -> &'static str {
        match CleanGroup::of(item) {
            CleanGroup::SystemJunk => "🧹",
            CleanGroup::AppCache => "🌐",
            CleanGroup::LargeFiles => "📦",
            CleanGroup::DevBuild => {
                if item.path.ends_with("files-2.1") {
                    "📦"
                } else {
                    "📁"
                }
            }
        }
    }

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
        let hover_bg = if item.selected {
            t.accent.opacity(if dark { 0.14 } else { 0.085 })
        } else {
            t.text.opacity(if dark { 0.045 } else { 0.025 })
        };
        let ai_hint = self.ai_recommendation(item);
        let suggest_junction = ai_hint.is_some_and(|(msg, _)| msg.contains("软链接"));
        let modified_hint = (item.modified > 0)
            .then(|| format!("修改于 {}", crate::views::inspector::age(item.modified)));

        let (dot_color, status_text): (gpui::Rgba, String) = if let Some(dup) = dup_info {
            if dup.is_newest {
                (t.success, format!("最新保留 · 共 {} 份", dup.count))
            } else {
                (t.warning, format!("重复副本 · {} 份之一", dup.count))
            }
        } else if let Some((tag, positive)) = ai_hint {
            (if positive { t.accent } else { t.warning }, tag.to_owned())
        } else {
            match item.tier {
                RiskTier::Tier0Safe => (t.success, "低风险可清".into()),
                RiskTier::Tier1Caution => (t.warning, "需注意".into()),
                RiskTier::Tier2Confirm => (t.text_tertiary, "人工核对".into()),
                RiskTier::Redline => (t.danger, "受保护".into()),
            }
        };

        let mut item_row = column()
            .id(SharedString::from(format!("clean-row-{idx}")))
            .relative()
            .w_full()
            .gap(px(t.spacing - 1.))
            .px(px(14.))
            .py(px(10.))
            .bg(if item.selected {
                t.sel_row_bg
            } else {
                gpui::rgba(0)
            })
            .hover(move |s| s.bg(hover_bg))
            .when(item.selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(7.))
                        .bottom(px(7.))
                        .w(px(2.))
                        .rounded_r(px(2.))
                        .bg(t.accent.opacity(0.45)),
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
                            .child(status_dot(dot_color))
                            .child(
                                label(status_text, t)
                                    .flex_shrink_0()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(dot_color),
                            )
                            .child(
                                heading(
                                    format!("{} {}", Self::item_semantic_icon(item), item.title),
                                    t,
                                )
                                .truncate(),
                            ),
                    )
                    .child(
                        label(format_bytes(item.bytes), t)
                            .flex_shrink_0()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(t.text),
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
                    (_, Some(age)) => format!("{age} · {}", item.side_effect),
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
            "📂 定位",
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
                            "🗑️ 回收站…"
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
                .pt(px(2.))
                .child(left_actions)
                .child(right_actions),
        )
    }

    fn render_category_card(
        &self,
        g_idx: usize,
        group: CleanGroup,
        dup_map: &[Option<SuspectedDuplicateInfo>],
        locked: bool,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (g_count, g_bytes, sel_count, _) = self.group_stats(group);
        let (g_dup_clusters, g_dup_extra) = self.group_duplicate_stats(dup_map, group);
        let safe_count = self
            .cleanup_items
            .iter()
            .filter(|i| CleanGroup::of(i) == group && i.tier == RiskTier::Tier0Safe)
            .count();
        let selected_card = self.active_clean_group == Some(group);
        let dark = t.mode == ThemeMode::Dark;

        let (dot_color, status_text) = if sel_count > 0 {
            (t.accent, format!("已选 {sel_count} 项"))
        } else if g_dup_clusters > 0 {
            (t.warning, format!("含 {g_dup_clusters} 组重复"))
        } else if safe_count > 0 {
            (t.success, "低风险可清".into())
        } else if g_count == 0 {
            (t.text_tertiary, "暂无项目".into())
        } else {
            (t.text_tertiary, "人工核对".into())
        };

        let mut action_btn = None;
        if !locked && g_count > 0 {
            if g_dup_clusters > 0 && g_dup_extra > 0 {
                action_btn = Some(primary(
                    btn(
                        format!("cat-dedup-{g_idx}"),
                        "去重",
                        t,
                        cx,
                        move |a, _| {
                            a.select_duplicate_extras(Some(group));
                            a.active_clean_group = Some(group);
                        },
                    )
                    .px(px(9.))
                    .py(px(3.)),
                    t,
                ));
            } else {
                let all_picked = sel_count == g_count;
                action_btn = Some(
                    btn(
                        format!("cat-pick-{g_idx}"),
                        if all_picked { "已全选" } else { "全选" },
                        t,
                        cx,
                        move |a, _| {
                            a.toggle_clean_group(group);
                            a.active_clean_group = Some(group);
                        },
                    )
                    .px(px(9.))
                    .py(px(3.)),
                );
            }
        }

        let hover_bg = if selected_card {
            t.hero_bg
        } else {
            t.card_muted
        };
        let hover_border = if selected_card {
            t.accent
        } else {
            t.border_strong
        };
        let press_bg = t.accent_soft;

        div()
            .id(SharedString::from(format!("cat-card-{g_idx}")))
            .flex_1()
            .min_w_0()
            .rounded(px(11.))
            .border_1()
            .border_color(if selected_card { t.accent } else { t.border })
            .bg(if selected_card { t.hero_bg } else { t.card_bg })
            .shadow(pill_shadow(t))
            .overflow_hidden()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg).border_color(hover_border))
            .active(move |s| s.bg(press_bg).border_color(t.accent))
            .tooltip(tooltip(
                format!("{}\n点击筛选此类明细；再点一次恢复全部", group.subtitle()),
                t,
            ))
            .on_click(cx.listener(move |a, _, _, cx| {
                a.active_clean_group = if a.active_clean_group == Some(group) {
                    a.set_notice("已显示全部分类明细");
                    None
                } else {
                    a.set_notice(format!("已筛选：{}", group.title()));
                    Some(group)
                };
                cx.notify();
            }))
            .child(pixel_dither_strip(
                selected_card || (group == CleanGroup::DevBuild && g_dup_clusters > 0),
                t,
            ))
            .child(
                column()
                    .p(px(10.))
                    .gap(px(6.))
                    .child(
                        row()
                            .flex_nowrap()
                            .justify_between()
                            .child(
                                label(format!("{} · {g_count} 项", group.tag()), t)
                                    .text_color(t.text_tertiary),
                            )
                            .child(label(group.short_hint(), t).text_color(t.text_tertiary)),
                    )
                    .child(
                        row()
                            .flex_nowrap()
                            .justify_between()
                            .gap(px(4.))
                            .child(
                                heading(format!("{} {}", group.icon(), group.title()), t)
                                    .truncate()
                                    .flex_1(),
                            )
                            .child(
                                label(format_bytes(g_bytes), t)
                                    .flex_shrink_0()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(
                                        if selected_card || (g_dup_clusters > 0 && !dark) {
                                            t.accent
                                        } else {
                                            t.text
                                        },
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .flex_nowrap()
                            .justify_between()
                            .pt(px(2.))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(5.))
                                    .child(status_dot(dot_color))
                                    .child(label(status_text, t).truncate()),
                            )
                            .when_some(action_btn, |r, b| r.child(b)),
                    ),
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

            if !self.cleanup_items.is_empty() {
                let total_bytes: u64 = self.cleanup_items.iter().map(|i| i.bytes).sum();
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

                let scope_label = self
                    .tree
                    .as_ref()
                    .map(|tree| tree.root_path.display().to_string())
                    .unwrap_or_else(|| "当前扫描".into());
                let headline = if dup_clusters > 0 {
                    format!(
                        "共 {} 可整理项目，保留最新副本可省 {}",
                        format_bytes(total_bytes),
                        format_bytes(dup_extra_bytes)
                    )
                } else if safe_bytes > 0 {
                    format!(
                        "发现 {} 可清理项目，含 {} 低风险安全项",
                        format_bytes(total_bytes),
                        format_bytes(safe_bytes)
                    )
                } else {
                    format!("共 {} 项待核对项目", format_bytes(total_bytes))
                };

                let mut hero_inner = column()
                    .p(px(14.))
                    .pb(px(10.))
                    .gap(px(8.))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                label(
                                    format!(
                                        "SMART CLEANUP · {scope_label} · {} 项候选",
                                        self.cleanup_items.len()
                                    ),
                                    t,
                                )
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(t.accent),
                            )
                            .child(note(format!("受保护 {} 处", self.protected_count), t)),
                    )
                    .child(heading(headline, t).text_base())
                    .child(note(
                        "所有删除均先经系统红线与文件身份校验，构建缓存与大文件同样支持「放入回收站（可还原）」。",
                        t,
                    ));

                if !locked {
                    let mut actions = row().justify_between().w_full().pt(px(2.));
                    let mut left = row().gap(px(6.));
                    if dup_clusters > 0 {
                        left = left.child(primary(
                            btn(
                                "pick-dup-extras",
                                format!("♻️ 一键去重 · 省 {}", format_bytes(dup_extra_bytes)),
                                t,
                                cx,
                                |a, _| a.select_duplicate_extras(None),
                            ),
                            t,
                        ));
                    }
                    if !safe_items.is_empty() {
                        let b = btn(
                            "smart-pick-safe",
                            format!("🛡️ 勾选低风险 ({})", safe_items.len()),
                            t,
                            cx,
                            |a, _| a.select_safe_preset(),
                        );
                        left = left.child(if dup_clusters == 0 { primary(b, t) } else { b });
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
                    hero_inner = hero_inner.child(actions);
                }

                let hero = card(t)
                    .p(px(0.))
                    .gap(px(0.))
                    .bg(t.hero_bg)
                    .border_color(t.hero_border)
                    .shadow(pill_shadow(t))
                    .child(hero_inner)
                    .child(pixel_horizon(t));
                pane = pane.child(hero);

                let has_filter = self.active_clean_group.is_some()
                    || self.dup_only
                    || self.ai_only
                    || self.low_only;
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
                        a.set_notice("已切回全部状态");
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
                            a.set_notice("已筛选：仅显示疑似重复副本");
                        },
                    ));
                }
                if self.assistant.current.is_some() {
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
                            a.set_notice("已筛选：仅显示 AI 核验与推荐项");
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
                        a.set_notice("已筛选：只看低风险安全项");
                    },
                ));

                pane = pane.child(
                    row()
                        .justify_between()
                        .child(
                            row()
                                .gap(px(6.))
                                .child(heading("分类视图", t))
                                .child(note("点击卡片筛选下方明细", t))
                                .when(has_filter, |r| {
                                    r.child(link_btn(
                                        "reset-clean-filters",
                                        format!("显示全部 ({})", self.cleanup_items.len()),
                                        t,
                                        cx,
                                        |a, _| {
                                            a.active_clean_group = None;
                                            a.dup_only = false;
                                            a.ai_only = false;
                                            a.low_only = false;
                                            a.set_notice("已恢复全部清理建议");
                                        },
                                    ))
                                }),
                        )
                        .child(seg),
                );

                let cols = if self.center_width() >= 700. { 4 } else { 2 };
                for chunk in CleanGroup::ALL.chunks(cols) {
                    let mut grid_row = row().flex_nowrap().w_full().gap(px(8.));
                    for &group in chunk {
                        let g_idx = CleanGroup::ALL
                            .iter()
                            .position(|&x| x == group)
                            .unwrap_or(0);
                        grid_row = grid_row.child(
                            self.render_category_card(g_idx, group, &dup_map, locked, t, cx),
                        );
                    }
                    pane = pane.child(grid_row);
                }
            }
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
        } else if self.cleanup_items.is_empty() {
            if !pending {
                pane = pane.child(note("未发现本地清理建议", t));
            }
        } else if !(pending && count == 0) {
            let mut rows: Vec<(usize, &crate::app::SelectableCleanupItem)> = self
                .cleanup_items
                .iter()
                .enumerate()
                .filter(|&(idx, item)| {
                    if pending {
                        return item.selected;
                    }
                    if let Some(group) = self.active_clean_group
                        && CleanGroup::of(item) != group
                    {
                        return false;
                    }
                    if self.dup_only && dup_map.get(idx).is_none_or(Option::is_none) {
                        return false;
                    }
                    if self.ai_only
                        && !self.ai_matches.contains(&item.path)
                        && !self.assistant.local_review.contains(&idx)
                    {
                        return false;
                    }
                    if self.low_only && item.tier != RiskTier::Tier0Safe {
                        return false;
                    }
                    true
                })
                .collect();

            rows.sort_by_key(|&(idx, item)| {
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

            if rows.is_empty() {
                pane = pane.child(
                    card(t)
                        .child(note("当前筛选条件下暂无匹配项", t))
                        .child(btn(
                            "empty-reset-filter",
                            "显示全部清理建议",
                            t,
                            cx,
                            |a, _| {
                                a.active_clean_group = None;
                                a.dup_only = false;
                                a.ai_only = false;
                                a.low_only = false;
                            },
                        )),
                );
            } else {
                let list_title = if pending {
                    "待清理已选明细".to_owned()
                } else if let Some(g) = self.active_clean_group {
                    format!("{} · 同组副本相邻排序（最新置顶）", g.title())
                } else {
                    "全部明细 · 同组副本相邻排序（最新置顶）".to_owned()
                };
                let mut list_card = group_list(t).shadow(pill_shadow(t)).child(
                    row()
                        .flex_nowrap()
                        .justify_between()
                        .px(px(14.))
                        .py(px(9.))
                        .bg(t.toolbar_bg)
                        .child(heading(list_title, t))
                        .child(label(format!("{} 项", rows.len()), t)),
                );
                for (idx, _) in rows {
                    list_card = list_card.child(
                        self.cleanup_item_row(
                            idx,
                            dup_map.get(idx).and_then(|v| v.as_ref()),
                            pending,
                            locked,
                            t,
                            cx,
                        )
                        .border_t_1()
                        .border_color(t.row_line),
                    );
                }
                pane = pane.child(list_card);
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
                    .hover(|s| s.bg(t.text.opacity(0.04)))
                    .active(|s| s.bg(t.accent_soft))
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
