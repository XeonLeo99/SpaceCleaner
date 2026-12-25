mod confirmation;
mod history;
mod suggestions;

use super::*;

pub(in crate::views) fn action_label(action: CleanupActionKind) -> &'static str {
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
    pub(in crate::views) fn direct_button(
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

    pub(in crate::views) fn render_cleanup_tab(
        &self,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.cleanup_items.iter().filter(|i| i.selected);
        let count = selected.clone().count();
        let total = selected.map(|i| i.bytes).sum();
        let mut seg = seg_track(t).flex_wrap();
        for (page, name) in [
            (CleanupPage::Suggestions, "🧹 清理建议"),
            (CleanupPage::Plan, "离线规划"),
            (CleanupPage::Pending, "待清理"),
            (CleanupPage::History, "清理记录"),
            (CleanupPage::Recycle, "🗑️ 回收站"),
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
            CleanupPage::History => pane = self.render_history_tab(pane, locked, t, cx),
            CleanupPage::Recycle => pane = pane.child(self.recycle_view(t, cx)),
            page => {
                pane = self.render_suggestions_and_pending(
                    pane,
                    page == CleanupPage::Pending,
                    locked,
                    count,
                    total,
                    t,
                    cx,
                );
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
                            .flex_nowrap()
                            .justify_between()
                            .bg(t.toolbar_bg)
                            .border_t_1()
                            .border_color(t.border)
                            .px(px(14.))
                            .py(px(9.))
                            .child(if count == 0 {
                                row().child(note(
                                    "勾选清理项或点击「一键去重」，即可在此确认清理",
                                    t,
                                ))
                            } else {
                                row()
                                    .gap(px(6.))
                                    .child(heading(
                                        format!("已选 {count} 项 · 约 {}", format_bytes(total)),
                                        t,
                                    ))
                                    .when(!locked, |r| {
                                        r.child(ghost(
                                            "footer-clear-pick",
                                            "清空",
                                            t,
                                            cx,
                                            |a, _| a.clear_pending_selection(),
                                        ))
                                    })
                                    .when(self.cleanup_page == CleanupPage::Suggestions, |r| {
                                        r.child(link_btn(
                                            "footer-manage-pending",
                                            "仅看已选 →",
                                            t,
                                            cx,
                                            |a, _| a.center(CleanupPage::Pending),
                                        ))
                                    })
                            })
                            .when(count > 0 && !locked, |el| {
                                el.child(if self.scans.restored {
                                    primary(
                                        btn("review", "刷新后确认清理", t, cx, |a, _| {
                                            a.rescan()
                                        }),
                                        t,
                                    )
                                } else {
                                    primary(
                                        btn(
                                            "review",
                                            format!(
                                                "立即清理 ({count} 项 · {})…",
                                                format_bytes(total)
                                            ),
                                            t,
                                            cx,
                                            |a, _| a.review(None),
                                        ),
                                        t,
                                    )
                                })
                            }),
                    )
                },
            )
            .into_any_element()
    }
}
