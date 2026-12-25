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
            let headline = recycled
                .map(|n| format!("已移入回收站约 {}", format_bytes(n)))
                .unwrap_or_else(|| net_label(Self::measured_net(report)));
            let mut summary = card(t).child(
                row()
                    .child(note(crate::views::inspector::age(report.time), t))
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
