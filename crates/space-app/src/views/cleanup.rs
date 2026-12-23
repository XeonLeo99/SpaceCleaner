use super::*;

pub(super) fn action_label(action: CleanupActionKind) -> &'static str {
    match action {
        CleanupActionKind::RecycleBin => "移入回收站",
        CleanupActionKind::RecycleContents => "仅内容移入回收站",
        CleanupActionKind::BackupAndClean => "备份后清理",
        CleanupActionKind::Official(cmd) => cmd.label(),
    }
}

impl SpaceCleanerApp {
    pub(super) fn render_cleanup_tab(&self, t: AppleTheme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.cleanup_items.iter().filter(|i| i.selected);
        let count = selected.clone().count();
        let total = selected.map(|i| i.bytes).sum();
        let mut tabs = row().p(px(10.));
        for (page, name) in [
            (CleanupPage::Suggestions, "清理建议"),
            (CleanupPage::Pending, "待清理"),
            (CleanupPage::History, "清理记录"),
            (CleanupPage::Backups, "备份与恢复"),
        ] {
            tabs = tabs.child(
                btn(format!("center-{name}"), name, t, cx, move |a, _| {
                    a.center(page)
                })
                .when(page == self.cleanup_page, |el| primary(el, t)),
            );
        }
        let mut pane = scroll(format!("cleanup-{:?}-{}", self.cleanup_page, self.low_only));
        let locked = self.cleanup_busy || self.active_scan.is_some() || self.stale_tree;
        match self.cleanup_page {
            CleanupPage::History => {
                if self.cleanup_history.is_empty() {
                    pane = pane.child(note("本次会话还没有清理记录。", t));
                }
                for report in &self.cleanup_history {
                    let ok = report.outcomes.iter().filter(|o| o.ok).count();
                    let recycled = report
                        .outcomes
                        .iter()
                        .filter(|o| {
                            o.ok && matches!(
                                o.action,
                                CleanupActionKind::RecycleBin | CleanupActionKind::RecycleContents
                            )
                        })
                        .map(|o| o.estimated_bytes)
                        .sum();
                    let mut summary = card(t)
                        .child(heading(
                            format!(
                                "成功 {ok}/{} 项 · 实测释放 {}",
                                report.outcomes.len(),
                                format_bytes(report.total_freed_bytes)
                            ),
                            t,
                        ))
                        .child(note(
                            format!(
                                "移入回收站约 {} · 不一定立即释放空间",
                                format_bytes(recycled)
                            ),
                            t,
                        ));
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
            }
            CleanupPage::Backups => {
                if self.backups.is_empty() {
                    pane = pane.child(note("暂无备份。备份后清理的内容可在这里恢复。", t));
                }
                for (idx, b) in self.backups.iter().enumerate() {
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
                                .child(note(b.backup_dir.clone(), t))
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
            page => {
                let pending = page == CleanupPage::Pending;
                if !pending {
                    let summary = if self.ai_only {
                        format!("本次 AI 低风险建议 · {} 项", self.ai_matches.len())
                    } else {
                        format!(
                            "候选 {} 项 · 受保护 {} 处",
                            self.cleanup_items.len(),
                            self.protected_count
                        )
                    };
                    pane = pane.child(row().justify_between().child(note(summary, t)).child(btn(
                        "low-only",
                        if self.low_only {
                            "查看全部"
                        } else {
                            "只看低风险"
                        },
                        t,
                        cx,
                        |a, _| {
                            a.low_only = !a.low_only;
                            a.ai_only = false;
                        },
                    )));
                }
                if self.tree.is_none() {
                    pane = pane.child(note("请选择磁盘或文件夹开始扫描。", t));
                } else if self.cleanup_items.is_empty() || pending && count == 0 {
                    pane = pane.child(note(
                        if pending {
                            "还没有加入待清理的项目"
                        } else {
                            "未发现本地清理建议"
                        },
                        t,
                    ));
                }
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
                        .filter(|(_, i)| {
                            i.tier == tier
                                && if pending {
                                    i.selected
                                } else {
                                    !self.ai_only || self.ai_matches.contains(&i.path)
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
                    for (idx, item) in rows {
                        let path = PathBuf::from(&item.path);
                        let mut item_card = card(t)
                            .border_color(if item.selected { t.accent } else { t.border })
                            .child(
                                row()
                                    .justify_between()
                                    .child(heading(item.title.clone(), t))
                                    .child(label(format_bytes(item.bytes), t)),
                            )
                            .child(note(item.path.clone(), t))
                            .child(note(item.side_effect.clone(), t))
                            .child(
                                note(
                                    format!("{} · {}", item.source, action_label(item.action)),
                                    t,
                                )
                                .text_color(t.accent),
                            );
                        let mut buttons = row().child(btn(
                            format!("clean-open-{idx}"),
                            "定位",
                            t,
                            cx,
                            move |_, _| {
                                let _ = open_in_explorer(&path);
                            },
                        ));
                        if !locked {
                            buttons = buttons.child(
                                btn(
                                    format!("select-{idx}"),
                                    if item.selected {
                                        "✓ 移出待清理"
                                    } else {
                                        "加入待清理"
                                    },
                                    t,
                                    cx,
                                    move |a, _| a.toggle_pending(idx),
                                )
                                .text_color(t.accent),
                            );
                        }
                        item_card = item_card.child(buttons);
                        pane = pane.child(item_card);
                    }
                }
                if !pending && !locked && !self.low_only {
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
                    CleanupPage::Suggestions | CleanupPage::Pending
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
                            .when(count > 0 && !locked, |el| {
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
                            }),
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
        let title = match confirmation {
            Confirmation::Jobs(jobs) => {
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
                body = body.child(note(
                    "预计处理容量不等于立即释放的空间。移入回收站的项目仍占用磁盘。",
                    t,
                ));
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
            Confirmation::Backup { manifest, restore } => {
                body = body.child(note(manifest.backup_dir.clone(), t)).children(
                    manifest
                        .items
                        .iter()
                        .map(|i| note(i.original_path.clone(), t)),
                );
                if *restore {
                    "恢复这些备份？同名文件会被覆盖".into()
                } else {
                    "永久删除这份备份？删除后无法回滚".into()
                }
            }
        };
        overlay().child(
            modal(t)
                .h_full()
                .max_h(px(530.))
                .child(heading(title, t))
                .child(body)
                .child(
                    row()
                        .justify_end()
                        .child(btn("cancel-job", "取消", t, cx, |a, _| {
                            a.confirmation = None
                        }))
                        .child(
                            primary(btn("confirm-job", "确认执行", t, cx, |a, _| a.confirm()), t)
                                .bg(t.danger),
                        ),
                ),
        )
    }
}
