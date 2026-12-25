use super::*;
use crate::views::impact::{net_label, signed_bytes};

impl SpaceCleanerApp {
    pub(super) fn render_history_tab(
        &self,
        mut pane: Stateful<Div>,
        locked: bool,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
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
            let headline = if count == 1 {
                let only = &report.outcomes[0];
                let bytes = only.estimated_bytes.max(only.freed_bytes);
                if matches!(
                    only.action,
                    CleanupActionKind::RecycleBin | CleanupActionKind::RecycleContents
                ) {
                    format!("已移入回收站：{}（{}）", only.title, format_bytes(bytes))
                } else {
                    format!(
                        "{} · {}（{}）",
                        only.title,
                        net_label(Self::measured_net(report)),
                        format_bytes(bytes)
                    )
                }
            } else {
                recycled
                    .map(|n| format!("已移入回收站 {count} 项（约 {}）", format_bytes(n)))
                    .unwrap_or_else(|| {
                        format!("{} · {count} 项", net_label(Self::measured_net(report)))
                    })
            };
            let has_extra =
                count > 4 || !report.drive_deltas.is_empty() || report.backup_id.is_some();
            let toggle_text = if open {
                "收起 ▴".to_string()
            } else if count > 4 {
                format!("展开全部 {count} 项 ▾")
            } else {
                "空间详情 ▾".to_string()
            };
            let mut summary = card(t).child(
                row()
                    .justify_between()
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .child(note(crate::views::inspector::age(report.time), t))
                            .child(heading(headline, t).truncate())
                            .child(
                                note(format!("成功 {ok}/{count} 项"), t)
                                    .when(ok < count, |el| el.text_color(t.danger)),
                            ),
                    )
                    .when(has_extra, |r| {
                        r.child(btn(
                            format!("cleanup-report-{idx}"),
                            toggle_text,
                            t,
                            cx,
                            move |a, _| a.impact.expanded_batch = (!open).then_some(idx),
                        ))
                    }),
            );
            if recycled.is_some() {
                summary =
                    summary.child(row().child(note("移入回收站不会立即腾出空间。", t)).child(
                        link_btn(
                            format!("history-bin-{idx}"),
                            "查看回收站 →",
                            t,
                            cx,
                            |a, _| a.center(CleanupPage::Recycle),
                        ),
                    ));
            }
            let visible_count = if open { count } else { count.min(4) };
            for o in report.outcomes.iter().take(visible_count) {
                let tag = match o.action {
                    CleanupActionKind::RecycleBin => "🗑️ 移入回收站",
                    CleanupActionKind::RecycleContents => "🗑️ 内容进回收站",
                    CleanupActionKind::PurgeBuildCache => "⚡ 清除缓存",
                    CleanupActionKind::BackupAndClean => "📦 跨盘备份",
                    CleanupActionKind::MoveAndJunction => "🔗 迁移软链接",
                    CleanupActionKind::Official(_) => "🛠 维护命令",
                };
                let size_text = format_bytes(o.estimated_bytes.max(o.freed_bytes));
                summary = summary.child(
                    column()
                        .gap(px(2.))
                        .px(px(9.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .bg(t.card_muted)
                        .child(
                            row()
                                .flex_nowrap()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    row()
                                        .flex_1()
                                        .min_w_0()
                                        .flex_nowrap()
                                        .gap(px(6.))
                                        .child(note(tag, t).flex_shrink_0().text_color(if o.ok {
                                            t.accent
                                        } else {
                                            t.danger
                                        }))
                                        .child(heading(o.title.clone(), t).truncate()),
                                )
                                .child(
                                    row()
                                        .flex_shrink_0()
                                        .flex_nowrap()
                                        .gap(px(6.))
                                        .child(label(size_text, t).text_color(t.text))
                                        .child(
                                            note(
                                                if o.ok {
                                                    "✓".to_string()
                                                } else {
                                                    format!("✕ {}", o.message)
                                                },
                                                t,
                                            )
                                            .text_color(if o.ok { t.success } else { t.danger }),
                                        ),
                                ),
                        )
                        .child(label(o.path.clone(), t).text_ellipsis_middle()),
                );
            }
            if !open && count > 4 {
                summary = summary.child(note(
                    format!(
                        "仅展示前 4 项，点击「展开全部 {count} 项 ▾」查看其余 {} 项。",
                        count - 4
                    ),
                    t,
                ));
            }
            if !open {
                pane = pane.child(summary);
                continue;
            }
            if !report.drive_deltas.is_empty() {
                summary = summary.child(row().child(note("操作期间可用空间变化", t)).children(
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
                                .text_color(if active {
                                    t.success
                                } else {
                                    t.warning
                                }),
                            ),
                    )
                    .child(note(
                        format!(
                            "{} · {}",
                            crate::views::inspector::age(j.created_secs),
                            j.original_path
                        ),
                        t,
                    ))
                    .child(label(format!("实际存储：{}", j.target_path), t).text_ellipsis_middle())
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
            pane = pane.child(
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
                            crate::views::inspector::age(b.created_secs),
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
                            let _ =
                                open_in_explorer(std::path::Path::new(&a.backups[idx].backup_dir));
                        },
                    ))
                    .when(!locked, |el| {
                        el.child(row().children([true, false].into_iter().map(|restore| {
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
                            .text_color(if restore {
                                t.accent
                            } else {
                                t.danger
                            })
                        })))
                    }),
            );
        }
        pane
    }
}
