use super::impact::{net_label, signed_bytes};
use super::*;

pub(super) fn action_label(action: CleanupActionKind) -> &'static str {
    match action {
        CleanupActionKind::RecycleBin => "移入回收站",
        CleanupActionKind::RecycleContents => "仅内容移入回收站",
        CleanupActionKind::BackupAndClean => "转存到其他盘 · 总占用不变",
        CleanupActionKind::MoveAndJunction => "迁移并建软链接 · 彻底释放本盘且防回写",
        CleanupActionKind::PurgeBuildCache => "永久清除缓存 · 不留备份",
        CleanupActionKind::Official(cmd) => cmd.label(),
    }
}

impl SpaceCleanerApp {
    fn cleanup_item_row(
        &self,
        idx: usize,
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
            .child(note(item.side_effect.clone(), t))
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
                    buttons = buttons.child(
                        btn(
                            format!("junction-item-{idx}"),
                            "🔗 迁至他盘+软链接…",
                            t,
                            cx,
                            move |a, _| a.review_junction_node(j_node),
                        )
                        .text_color(t.accent),
                    );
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

    pub(super) fn direct_button(
        &self,
        idx: usize,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let action = self.cleanup_items[idx].action;
        let refresh = self.scans.restored;
        let title = if refresh {
            "刷新后处理"
        } else {
            match action {
                CleanupActionKind::PurgeBuildCache => "清除缓存…",
                CleanupActionKind::BackupAndClean => "转存到其他盘…",
                CleanupActionKind::MoveAndJunction => "迁移并建软链接…",
                CleanupActionKind::Official(_) => "执行清理…",
                CleanupActionKind::RecycleBin | CleanupActionKind::RecycleContents => "移入回收站…",
            }
        };
        primary(
            btn(format!("clean-now-{idx}"), title, t, cx, move |a, _| {
                a.context_menu = None;
                if refresh {
                    a.rescan()
                } else {
                    a.review_by_index(idx)
                }
            }),
            t,
        )
    }
    pub(crate) fn close_dialog(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        overlay().child(
            modal(t)
                .max_w(px(430.))
                .child(heading("文件操作正在进行", t))
                .child(note(
                    "安全停止会等待当前文件或命令处理完毕，再关闭窗口。",
                    t,
                ))
                .child(
                    row()
                        .justify_end()
                        .child(btn("wait", "继续等待", t, cx, |a, _| {
                            a.close_pending = false
                        }))
                        .child(
                            btn("stop-exit", "安全停止后退出", t, cx, |a, _| {
                                a.quit_when_done = true;
                                a.close_pending = false;
                                a.cleanup_progress.cancel.store(true, Relaxed);
                                a.set_notice("正在等待文件操作安全结束…");
                            })
                            .text_color(t.danger),
                        ),
                ),
        )
    }
    pub(super) fn render_cleanup_tab(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.cleanup_items.iter().filter(|i| i.selected);
        let count = selected.clone().count();
        let total = selected.map(|i| i.bytes).sum();
        let mut seg = seg_track(t).flex_wrap();
        for (page, name) in [
            (CleanupPage::Suggestions, "清理建议"),
            (CleanupPage::Plan, "离线规划"),
            (CleanupPage::Pending, "待清理"),
            (CleanupPage::History, "清理记录"),
            (CleanupPage::Recycle, "回收站"),
        ] {
            seg = seg.child(seg_item(
                format!("center-{name}"),
                name,
                page == self.cleanup_page,
                t,
                cx,
                move |a, _| a.center(page),
            ));
        }
        let tabs = row()
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(t.border)
            .child(seg);
        let mut pane = scroll(format!("cleanup-{:?}-{}", self.cleanup_page, self.low_only));
        let locked = self.cleanup_busy || self.active_scan.is_some() || self.stale_tree;
        match self.cleanup_page {
            CleanupPage::Plan => pane = pane.child(self.plan_view(t, cx)),
            CleanupPage::History => {
                if !self.interrupted.is_empty() {
                    pane = pane.child(
                        card(t)
                            .child(heading("上次操作未正常结束", t))
                            .child(note(
                                "这些操作上次没有正常结束，请核对结果。软件不会自动重试。",
                                t,
                            ))
                            .children(self.interrupted.iter().map(|p| note(p.clone(), t)))
                            .child(
                                row()
                                    .child(btn("check-backup", "查看回收站", t, cx, |a, _| {
                                        a.center(CleanupPage::Recycle)
                                    }))
                                    .child(btn("acknowledge", "已核对", t, cx, |a, _| {
                                        if !a.cleanup_busy {
                                            a.interrupted.clear();
                                            let _ = std::fs::remove_file(
                                                space_core::elevation::app_data_dir()
                                                    .join("operation.pending"),
                                            );
                                        }
                                    })),
                            ),
                    );
                }
                pane = pane.child(self.impact_summary(t));
                if !self.impact.drives.is_empty() {
                    pane = pane.child(self.drive_impact(t));
                }
                if !self.cleanup_history.is_empty() {
                    pane = pane.child(heading("清理明细 · 最近 20 次", t));
                }
                for (idx, report) in self.cleanup_history.iter().enumerate() {
                    let ok = report.outcomes.iter().filter(|o| o.ok).count();
                    let count = report.outcomes.len();
                    let open = self.impact.expanded_batch == Some(idx);
                    let recycled = Self::recycled_bytes(report);
                    let headline = recycled
                        .map(|n| format!("已移入回收站约 {}", format_bytes(n)))
                        .unwrap_or_else(|| net_label(Self::measured_net(report)));
                    let mut summary = card(t).child(
                        row()
                            .child(note(super::inspector::age(report.time), t))
                            .child(heading(headline, t))
                            .child(
                                note(format!("成功 {ok}/{count} 项"), t)
                                    .when(ok < count, |el| el.text_color(t.danger)),
                            )
                            .child(btn(
                                format!("cleanup-report-{idx}"),
                                if open { "收起 ▴" } else { "明细 ▾" },
                                t,
                                cx,
                                move |a, _| a.impact.expanded_batch = (!open).then_some(idx),
                            )),
                    );
                    if recycled.is_some() {
                        summary = summary.child(
                            row()
                                .child(note("移入回收站不会立即腾出空间。", t))
                                .child(link_btn(
                                    format!("history-bin-{idx}"),
                                    "查看回收站 →",
                                    t,
                                    cx,
                                    |a, _| a.center(CleanupPage::Recycle),
                                )),
                        );
                    }
                    if !open {
                        pane = pane.child(summary);
                        continue;
                    }
                    if !report.drive_deltas.is_empty() {
                        summary =
                            summary.child(row().child(note("操作期间可用空间变化", t)).children(
                                report.drive_deltas.iter().map(|&(letter, delta)| {
                                    note(format!("{letter}: {}", signed_bytes(delta.into())), t)
                                }),
                            ));
                    }
                    if recycled.is_some() && !report.drive_deltas.is_empty() {
                        summary = summary.child(note(
                            "这是整盘的变化，回收站记录和其他程序写入都可能让可用空间略微减少。",
                            t,
                        ));
                    }
                    if let Some(id) = &report.backup_id {
                        summary = summary.child(note(format!("已备份 · {id}"), t));
                    }
                    for o in &report.outcomes {
                        summary = summary.child(
                            note(format!("{} · {} · {}", o.title, o.path, o.message), t)
                                .text_color(if o.ok { t.success } else { t.danger }),
                        );
                    }
                    pane = pane.child(summary);
                }
                if !self.junctions.is_empty() {
                    pane = pane.child(btn(
                        "junctions-toggle",
                        format!(
                            "{} 跨盘软链接迁移记录 · {} 份",
                            if self.show_junctions { "▾" } else { "▸" },
                            self.junctions.len()
                        ),
                        t,
                        cx,
                        |a, _| a.show_junctions = !a.show_junctions,
                    ));
                }
                for (idx, j) in self
                    .junctions
                    .iter()
                    .enumerate()
                    .filter(|_| self.show_junctions)
                {
                    let active = space_ai::cleaner::junction_is_active(j);
                    let target_dir = PathBuf::from(&j.target_path);
                    pane = pane.child(
                        card(t)
                            .child(
                                row()
                                    .justify_between()
                                    .child(heading(
                                        format!("{} · {}", j.id, format_bytes(j.size_bytes)),
                                        t,
                                    ))
                                    .child(
                                        label(
                                            if active {
                                                "● 软链接生效中"
                                            } else {
                                                "○ 链接已变更"
                                            },
                                            t,
                                        )
                                        .text_color(if active { t.success } else { t.warning }),
                                    ),
                            )
                            .child(note(
                                format!(
                                    "{} · {}",
                                    super::inspector::age(j.created_secs),
                                    j.original_path
                                ),
                                t,
                            ))
                            .child(
                                label(format!("实际存储：{}", j.target_path), t)
                                    .text_ellipsis_middle(),
                            )
                            .child(
                                row()
                                    .child(btn(
                                        format!("open-jn-{idx}"),
                                        "打开目标盘目录",
                                        t,
                                        cx,
                                        move |_, _| {
                                            let _ = open_in_explorer(&target_dir);
                                        },
                                    ))
                                    .when(!locked, |r| {
                                        r.child(
                                            btn(
                                                format!("restore-jn-{idx}"),
                                                "迁回原盘并解除链接",
                                                t,
                                                cx,
                                                move |a, _| {
                                                    a.confirmation = Some(Confirmation::Junction {
                                                        manifest: a.junctions[idx].clone(),
                                                    })
                                                },
                                            )
                                            .text_color(t.accent),
                                        )
                                    }),
                            ),
                    );
                }
                if !self.backups.is_empty() {
                    pane = pane.child(btn(
                        "transfers",
                        format!(
                            "{} 跨盘转存记录 · {} 份",
                            if self.show_transfers { "▾" } else { "▸" },
                            self.backups.len()
                        ),
                        t,
                        cx,
                        |a, _| a.show_transfers = !a.show_transfers,
                    ));
                }
                for (idx, b) in self
                    .backups
                    .iter()
                    .enumerate()
                    .filter(|_| self.show_transfers)
                {
                    pane =
                        pane.child(
                            card(t)
                                .child(heading(
                                    format!(
                                        "{} · {} 项 · {}",
                                        b.id,
                                        b.items.len(),
                                        format_bytes(b.total_bytes)
                                    ),
                                    t,
                                ))
                                .child(note(
                                    format!(
                                        "{} · 建议观察 {} 天",
                                        super::inspector::age(b.created_secs),
                                        b.observe_days
                                    ),
                                    t,
                                ))
                                .child(note(b.backup_dir.clone(), t))
                                .child(btn(
                                    format!("open-bk-{idx}"),
                                    "打开位置",
                                    t,
                                    cx,
                                    move |a, _| {
                                        let _ = open_in_explorer(std::path::Path::new(
                                            &a.backups[idx].backup_dir,
                                        ));
                                    },
                                ))
                                .when(!locked, |el| {
                                    el.child(row().children([true, false].into_iter().map(
                                        |restore| {
                                            btn(
                                                format!("backup-{idx}-{restore}"),
                                                if restore {
                                                    "恢复备份"
                                                } else {
                                                    "删除备份"
                                                },
                                                t,
                                                cx,
                                                move |a, _| {
                                                    a.conflict = Default::default();
                                                    a.confirmation = Some(Confirmation::Backup {
                                                        manifest: a.backups[idx].clone(),
                                                        restore,
                                                    })
                                                },
                                            )
                                            .text_color(if restore { t.accent } else { t.danger })
                                        },
                                    )))
                                }),
                        );
                }
            }
            CleanupPage::Recycle => pane = pane.child(self.recycle_view(t, cx)),
            page => {
                let pending = page == CleanupPage::Pending;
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
                        pane = pane
                            .child(note(format!("本次仅处理：{}", tree.root_path.display()), t));
                    }
                }
                if !pending {
                    if self.ai_only && !self.assistant.dismissed.is_empty() {
                        pane = pane.child(btn(
                            "undo-keep-center",
                            "撤销上次保留",
                            t,
                            cx,
                            |a, _| a.restore_finding(),
                        ));
                    }
                    let summary = if self.ai_only {
                        if self.low_only {
                            format!("本次诊断 · {} 项低风险建议", self.ai_matches.len())
                        } else {
                            format!("本次诊断 · {} 项待复核", self.assistant.local_review.len())
                        }
                    } else {
                        format!(
                            "候选 {} 项 · 受保护 {} 处",
                            self.cleanup_items.len(),
                            self.protected_count
                        )
                    };
                    if !self.ai_only && !self.cleanup_items.is_empty() {
                        use crate::app::smart_clean::CleanGroup;
                        let safe_items: Vec<_> = self
                            .cleanup_items
                            .iter()
                            .filter(|i| i.tier == RiskTier::Tier0Safe)
                            .collect();
                        let safe_bytes: u64 = safe_items.iter().map(|i| i.bytes).sum();
                        let ai_confirmed = self
                            .cleanup_items
                            .iter()
                            .filter(|i| i.source == "AI + 本地规则")
                            .count();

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
                                "结合传统电脑管家分类勾选与 AI 风险研判：系统红线永不误删，执行前统一弹窗二次确认。",
                                t,
                            ));
                        let has_ai_report = self
                            .assistant
                            .current
                            .as_ref()
                            .is_some_and(|r| !r.local_only && !r.answer.trim().is_empty());
                        if ai_confirmed > 0 || has_ai_report {
                            let status_msg = if ai_confirmed > 0 {
                                format!(
                                    "✦ AI + 本地规则已完成双重核验：{ai_confirmed} 项可放心清理"
                                )
                            } else {
                                "✦ AI 深度体检报告已就绪，点击右侧查看具体分析与软链接建议".into()
                            };
                            hero = hero.child(
                                row()
                                    .justify_between()
                                    .child(note(status_msg, t).text_color(t.accent))
                                    .child(link_btn(
                                        "smart-view-ai",
                                        "查看 AI 报告 →",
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
                        }
                        if !locked {
                            let mut actions = row().gap(px(6.));
                            if count > 0 && !self.scans.restored {
                                actions = actions.child(primary(
                                    btn(
                                        "smart-clean-now",
                                        format!(
                                            "立即一键清理 ({count} 项 · {})…",
                                            format_bytes(total)
                                        ),
                                        t,
                                        cx,
                                        |a, _| a.review(None),
                                    ),
                                    t,
                                ));
                            }
                            if !safe_items.is_empty() {
                                actions = actions.child(
                                    btn(
                                        "smart-pick-safe",
                                        "一键勾选低风险",
                                        t,
                                        cx,
                                        |a, _| a.select_safe_preset(),
                                    )
                                    .when(count == 0, |b| primary(b, t)),
                                );
                            }
                            actions = actions.child(
                                btn("smart-ai-audit", "✦ AI 深度体检", t, cx, |a, _| {
                                    a.ai_smart_clean()
                                })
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
                        && crate::app::smart_clean::CleanGroup::ALL
                            .into_iter()
                            .filter(|&g| self.group_stats(g).0 > 0)
                            .all(|g| self.open_clean_groups.contains(&g));
                    let toolbar = row().justify_between().child(note(summary, t)).child(
                        row()
                            .gap(px(4.))
                            .when(!self.ai_only && !self.cleanup_items.is_empty(), |r| {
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
                            })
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
                } else if !pending && !self.ai_only {
                    // Accordion category cards: clicking any category expands/collapses its items inline.
                    use crate::app::smart_clean::CleanGroup;
                    let dark = t.mode == ThemeMode::Dark;
                    let hdr_hover = t.text.opacity(if dark { 0.06 } else { 0.035 });
                    let hdr_press = t.text.opacity(if dark { 0.11 } else { 0.07 });
                    for (g_idx, group) in CleanGroup::ALL.into_iter().enumerate() {
                        let items: Vec<(usize, &crate::app::SelectableCleanupItem)> = self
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
                                            }),
                                    )
                                    .child(note(group.subtitle(), t)),
                            )
                            .when(!locked, |r| {
                                r.child(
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
                                    self.cleanup_item_row(idx, pending, locked, t, cx)
                                        .border_t_1()
                                        .border_color(t.border),
                                );
                            }
                        }
                        pane = pane.child(group_card);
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
                                self.cleanup_item_row(idx, pending, locked, t, cx)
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
                    let mut commands = card(t)
                        .child(heading("独立维护工具", t))
                        .child(note("按工具默认范围执行，不受当前目录和筛选限制。", t));
                    for cmd in [
                        OfficialCmd::PipCachePurge,
                        OfficialCmd::NpmCacheClean,
                        OfficialCmd::DismComponentCleanup,
                    ] {
                        commands =
                            commands.child(btn(cmd.label(), cmd.label(), t, cx, move |a, _| {
                                a.confirmation = Some(Confirmation::Command(cmd))
                            }));
                    }
                    pane = pane.child(commands);
                }
            }
        }
        column()
            .flex_1()
            .min_h_0()
            .gap(px(0.))
            .child(tabs)
            .child(pane)
            .when(
                matches!(
                    self.cleanup_page,
                    CleanupPage::Suggestions | CleanupPage::Pending | CleanupPage::Plan
                ),
                |el| {
                    el.child(
                        row()
                            .justify_between()
                            .bg(t.toolbar_bg)
                            .p(px(10.))
                            .child(note(
                                format!("已选 {count} 项 · 约 {}", format_bytes(total)),
                                t,
                            ))
                            .when(
                                count > 0
                                    && !locked
                                    && !(self.cleanup_page == CleanupPage::Pending
                                        && self.scans.restored),
                                |el| {
                                    el.child(primary(
                                        btn(
                                            "review",
                                            if self.cleanup_page == CleanupPage::Pending {
                                                "检查并清理"
                                            } else {
                                                "查看全部已选 →"
                                            },
                                            t,
                                            cx,
                                            |a, _| {
                                                if a.cleanup_page == CleanupPage::Pending {
                                                    a.review(None)
                                                } else {
                                                    a.center(CleanupPage::Pending)
                                                }
                                            },
                                        ),
                                        t,
                                    ))
                                },
                            ),
                    )
                },
            )
            .into_any_element()
    }

    pub(crate) fn render_confirmation(
        &self,
        confirmation: &Confirmation,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = scroll("confirm-list").p(px(4.));
        let mut confirm_label = "确认执行";
        let title = match confirmation {
            Confirmation::Jobs(jobs) => {
                let plan = self.preview_jobs(jobs);
                if jobs.iter().all(|j| {
                    matches!(
                        j.action,
                        CleanupActionKind::RecycleBin | CleanupActionKind::RecycleContents
                    )
                }) {
                    confirm_label = "确认移入回收站";
                }
                body = body.child(super::insights::forecast(&plan, t));
                let caches: Vec<_> = jobs
                    .iter()
                    .filter(|j| j.action == CleanupActionKind::PurgeBuildCache)
                    .collect();
                if !caches.is_empty() {
                    confirm_label = if caches.len() == jobs.len() {
                        "确认永久清除缓存"
                    } else {
                        "确认执行并永久清除缓存"
                    };
                    body = body.child(
                        heading(
                            format!(
                                "{} 项构建缓存将永久删除，不进回收站，也不创建备份。",
                                caches.len()
                            ),
                            t,
                        )
                        .text_color(t.danger),
                    );
                    if caches.iter().any(|j| {
                        j.path
                            .file_name()
                            .is_some_and(|name| name.eq_ignore_ascii_case("files-2.1"))
                    }) {
                        body=body.child(note("包含已下载的依赖包。下次构建需要联网；如果仓库不再提供这些包，项目可能无法构建。",t).text_color(t.warning));
                    }
                }
                let junctions: Vec<_> = jobs
                    .iter()
                    .filter(|j| j.action == CleanupActionKind::MoveAndJunction)
                    .collect();
                if !junctions.is_empty() {
                    if junctions.len() == jobs.len() {
                        confirm_label = "确认迁移并建软链接";
                    }
                    body = body.child(
                        card(t)
                            .bg(t.accent_soft)
                            .child(heading("跨盘迁移 + NTFS 系统软链接（Junction）", t))
                            .child(note(
                                "将目录完整迁移到空间充足的另一块 NTFS 磁盘（SpaceCleanerMoved），并在原路径建立系统软链接：原盘立即腾出空间，软件后续新生成的缓存会自动落到目标盘。随时可在「清理记录 → 跨盘软链接迁移记录」无损迁回。",
                                t,
                            )),
                    );
                }
                if plan.backup > 0 && junctions.is_empty() {
                    body = body.child(note(
                        "其他盘空间不足时会保留原文件。转存后可在「清理记录 → 跨盘转存记录」还原。",
                        t,
                    ));
                }
                for job in jobs {
                    let mut item = card(t)
                        .child(heading(
                            format!("{} · {}", job.title, format_bytes(job.estimated_bytes)),
                            t,
                        ))
                        .child(note(job.path.display().to_string(), t))
                        .child(note(action_label(job.action), t).text_color(t.accent));
                    if let Some(source) = self
                        .cleanup_items
                        .iter()
                        .find(|i| std::path::Path::new(&i.path) == job.path)
                    {
                        item = item
                            .child(badge(source.tier, t))
                            .child(note(source.side_effect.clone(), t));
                    }
                    if matches!(job.action, CleanupActionKind::Official(_)) {
                        item = item.child(
                            note("清理工具的默认缓存，无法从回收站恢复。", t).text_color(t.warning),
                        );
                    }
                    body = body.child(item);
                }
                if !self.running_blockers.is_empty() {
                    body = body.child(
                        note(
                            format!(
                                "可能占用文件的程序：{}。建议先关闭相关程序。",
                                self.running_blockers.join("、")
                            ),
                            t,
                        )
                        .text_color(t.warning),
                    );
                }
                format!(
                    "确认处理 {} 项 · 约 {}",
                    jobs.len(),
                    format_bytes(jobs.iter().map(|i| i.estimated_bytes).sum())
                )
            }
            Confirmation::Command(cmd) => {
                body=body.child(note(cmd.label(),t)).child(note("将对系统或当前工具默认缓存执行维护，不限于正在浏览的目录。此操作不能通过回收站还原。",t));
                "执行维护命令？".into()
            }
            Confirmation::Recycle { entry, permanent } => {
                body = body
                    .child(heading(entry.name.clone(), t))
                    .child(note(entry.original_path.clone(), t))
                    .child(note(
                        format!(
                            "原始大小 {}",
                            entry
                                .size
                                .map(format_bytes)
                                .unwrap_or_else(|| "未知".into())
                        ),
                        t,
                    ));
                if *permanent {
                    confirm_label = "确认彻底删除";
                    body = body.child(
                        note("此操作会从 Windows 回收站永久删除该项目，无法恢复。", t)
                            .text_color(t.danger),
                    );
                    "彻底删除这个项目？".into()
                } else {
                    confirm_label = "确认还原";
                    body = body.child(note(
                        "将恢复到原位置。遇到同名文件时保留原文件，不覆盖。",
                        t,
                    ));
                    "还原这个项目？".into()
                }
            }
            Confirmation::Junction { manifest } => {
                confirm_label = "确认迁回原盘";
                body = body
                    .child(heading(
                        format!("原路径：{}", manifest.original_path),
                        t,
                    ))
                    .child(note(format!("目标盘存储：{}", manifest.target_path), t))
                    .child(note(
                        format!("数据大小：{}", format_bytes(manifest.size_bytes)),
                        t,
                    ))
                    .child(note(
                        "将先解除原路径软链接并把数据完整拷回原盘，完成后删除目标盘副本。请确保相关软件已关闭且原盘有足够可用空间。",
                        t,
                    ));
                "确认迁回原盘并解除软链接？".into()
            }
            Confirmation::Backup { manifest, restore } => {
                body = body.child(note(manifest.backup_dir.clone(), t)).children(
                    manifest
                        .items
                        .iter()
                        .map(|i| note(i.original_path.clone(), t)),
                );
                if *restore {
                    use space_ai::cleaner::Conflict;
                    let mut choices = row();
                    for (title, policy) in [
                        ("保留两个版本", Conflict::KeepBoth),
                        ("跳过已有文件", Conflict::Skip),
                        ("替换同名文件", Conflict::Replace),
                    ] {
                        choices = choices.child(
                            btn(title, title, t, cx, move |a, _| a.conflict = policy)
                                .when(policy == self.conflict, |el| primary(el, t)),
                        );
                    }
                    body = body.child(heading("遇到同名文件时", t)).child(choices);
                    "恢复这些备份？".into()
                } else {
                    "永久删除这份备份？删除后无法回滚".into()
                }
            }
        };
        overlay().child(
            modal(t)
                .h_full()
                .max_h(px(
                    if matches!(confirmation, Confirmation::Recycle { .. }) {
                        252.
                    } else {
                        530.
                    },
                ))
                .child(heading(title, t))
                .child(body)
                .child(
                    row()
                        .justify_end()
                        .child(btn("cancel-job", "取消", t, cx, |a, _| {
                            a.confirmation = None
                        }))
                        .child(
                            primary(
                                btn("confirm-job", confirm_label, t, cx, |a, _| a.confirm()),
                                t,
                            )
                            .when(
                                !matches!(
                                    confirmation,
                                    Confirmation::Recycle {
                                        permanent: false,
                                        ..
                                    } | Confirmation::Junction { .. }
                                ) && confirm_label != "确认迁移并建软链接",
                                |el| el.bg(t.danger),
                            ),
                        ),
                ),
        )
    }
}
