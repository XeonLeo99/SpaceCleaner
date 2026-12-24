//! Scan samples, not interpolated daily measurements. Bars are ordered by scan.
use super::inspector::age;
use super::*;
use space_ai::timeline::{Sample, software_changes};

fn signed(delta: i64) -> String {
    format!(
        "{}{}",
        if delta > 0 {
            "+"
        } else if delta < 0 {
            "−"
        } else {
            ""
        },
        format_bytes(delta.unsigned_abs())
    )
}

fn timestamp(seconds: i64) -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{FILETIME, SYSTEMTIME},
            System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
        };
        let ticks = (seconds.saturating_add(11644473600).max(0) as u64).saturating_mul(10_000_000);
        let ft = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        // Both output buffers are read only after successful conversions.
        unsafe {
            let mut utc: SYSTEMTIME = std::mem::zeroed();
            let mut local: SYSTEMTIME = std::mem::zeroed();
            if FileTimeToSystemTime(&ft, &mut utc) != 0
                && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0
            {
                return format!(
                    "{:02}/{:02} {:02}:{:02}",
                    local.wMonth, local.wDay, local.wHour, local.wMinute
                );
            }
        }
    }
    age(seconds)
}

fn reliable(row: &Sample) -> bool {
    !row.partial || row.total.is_some()
}
fn delta_text(before: u64, after: u64) -> String {
    if before == after {
        "无变化".into()
    } else {
        format!(
            "{} {}",
            if after > before { "增加" } else { "减少" },
            format_bytes(after.abs_diff(before))
        )
    }
}

impl SpaceCleanerApp {
    pub(super) fn local_trend_answer(
        &self,
        query: crate::app::trends::LocalQuery,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        if query == crate::app::trends::LocalQuery::Impact {
            return self.impact_summary(t);
        }
        let mut pane = column().child(
            label(
                self.tree
                    .as_ref()
                    .map(|tree| tree.root_path.display().to_string())
                    .unwrap_or_default(),
                t,
            )
            .text_ellipsis_middle(),
        );
        if self.trends.software {
            let Some((before, now)) = self.trends.software_pair() else {
                return pane.child(note("还没有两次可比的软件扫描。", t));
            };
            let mut diff = software_changes(before, now);
            diff.sort_by_key(|(_, delta)| std::cmp::Reverse(*delta));
            pane = pane.child(note(
                format!(
                    "{} → {} · 软件变化",
                    timestamp(before.time),
                    timestamp(now.time)
                ),
                t,
            ));
            if diff.is_empty() {
                return pane.child(note("没有检测到软件变化。", t));
            }
            for (name, delta) in diff.iter().take(4) {
                pane = pane.child(
                    row()
                        .justify_between()
                        .child(label(name.clone(), t))
                        .child(heading(signed(*delta), t)),
                );
            }
        } else {
            let (before, excluded, changes) = self.period_data();
            if self.trends.loading {
                return pane.child(note("正在比较两次扫描…", t));
            }
            if before.is_none() {
                return pane.child(note("没有可比的目录快照。下次按 F5 刷新后再试。", t));
            }
            pane = pane.child(note(format!("{} · 目录增长", self.period_label()), t));
            if excluded > 0 {
                pane = pane.child(note(format!("已排除 {excluded} 个读取不完整的范围。"), t));
            }
            let mut shown = Vec::<PathBuf>::new();
            for change in changes.iter().filter(|c| c.delta_bytes > 0) {
                let Some(id) = change.node_id else {
                    continue;
                };
                let path = PathBuf::from(&change.rel_path);
                if shown
                    .iter()
                    .any(|p| path.starts_with(p) || p.starts_with(&path))
                {
                    continue;
                }
                shown.push(path);
                pane = pane.child(
                    row()
                        .flex_nowrap()
                        .child(
                            btn(
                                format!("growth-local-{id}"),
                                change.rel_path.clone(),
                                t,
                                cx,
                                move |a, _| a.locate_node(id),
                            )
                            .flex_1()
                            .text_ellipsis_middle(),
                        )
                        .child(label(signed(change.delta_bytes), t)),
                );
                if shown.len() == 4 {
                    break;
                }
            }
            if shown.is_empty() {
                return pane.child(note("可比范围内没有明显增长。", t));
            }
            if let Some(tree) = &self.tree {
                let candidates = self
                    .cleanup_items
                    .iter()
                    .enumerate()
                    .filter(|(index, item)| {
                        item.source != "手动选择"
                            && shown.iter().any(|scope| {
                                PathBuf::from(&item.path).starts_with(tree.root_path.join(scope))
                            })
                            && self.retention_allows(*index)
                    })
                    .take(3)
                    .collect::<Vec<_>>();
                if !candidates.is_empty() {
                    pane = pane.child(heading("增长目录内的本地建议", t));
                    for (idx, _) in candidates {
                        pane = pane.child(self.suggestion_row(idx, false, t, cx));
                    }
                }
            }
            pane = pane.child(
                btn(
                    "query-explain",
                    "✦ 诊断增长并生成清单",
                    t,
                    cx,
                    |a, _| a.analyze_growth(),
                )
                .text_color(t.accent),
            );
        }
        pane.child(self.local_questions(t, cx))
    }
    pub(super) fn drive_trend(&self, letter: char, used: u64, t: AppleTheme) -> Div {
        let Some(last) = self.trends.home.get(&letter).and_then(|rows| {
            rows.iter().rev().find(|r| {
                r.total.is_some()
                    && self
                        .drives
                        .iter()
                        .any(|d| d.letter == letter && Some(d.total) == r.total)
            })
        }) else {
            return div();
        };
        note(
            format!(
                "距上次扫描（{}）· 已用{}",
                age(last.time),
                delta_text(last.used, used)
            ),
            t,
        )
    }
    pub(super) fn trend_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let state = &self.trends;
        let mut pane = column().child(
            row()
                .justify_between()
                .child(heading("空间时间线", t).text_lg())
                .child(
                    row().children(
                        [(0, "上次"), (7, "近 7 天"), (30, "近 30 天")]
                            .into_iter()
                            .map(|(days, name)| {
                                btn(format!("days-{days}"), name, t, cx, move |a, _| {
                                    a.change_period(days)
                                })
                                .when(days == state.days, |b| primary(b, t))
                            }),
                    ),
                ),
        );
        if let Some(error) = &state.history_error {
            pane = pane.child(note(error.clone(), t).text_color(t.warning));
        }
        let rows = state.samples();
        if let Some(last) = rows.last() {
            let active = state
                .hovered
                .and_then(|time| rows.iter().find(|s| s.time == time).copied())
                .unwrap_or(last);
            let prior = if state.days == 0 {
                rows.iter()
                    .rev()
                    .skip(1)
                    .find(|s| reliable(s) && s.total == last.total)
            } else {
                rows.iter()
                    .find(|s| s.time < last.time && reliable(s) && s.total == last.total)
            };
            let mut graph = card(t).child(
                row()
                    .justify_between()
                    .child(
                        heading(
                            format!(
                                "{} {}",
                                if last.total.is_some() {
                                    "磁盘已用"
                                } else {
                                    "已扫描占用"
                                },
                                format_bytes(last.used)
                            ),
                            t,
                        )
                        .text_lg(),
                    )
                    .when_some(prior.filter(|_| reliable(last)), |r, first| {
                        r.child(
                            note(
                                format!(
                                    "较 {} {}",
                                    timestamp(first.time),
                                    delta_text(first.used, last.used)
                                ),
                                t,
                            )
                            .text_color(if last.used > first.used {
                                t.warning
                            } else {
                                t.success
                            }),
                        )
                    }),
            );
            if rows.len() > 1 {
                let min = rows.iter().map(|r| r.used).min().unwrap();
                let max = rows.iter().map(|r| r.used).max().unwrap();
                let mut bars = row()
                    .flex_nowrap()
                    .items_end()
                    .gap(px(2.))
                    .h(px(78.))
                    .w_full()
                    .overflow_hidden();
                let step = rows.len().div_ceil(40);
                for group in rows.chunks(step) {
                    let point = group.last().unwrap();
                    let time = point.time;
                    let h = if min == max {
                        36.
                    } else {
                        10. + 66. * (point.used - min) as f32 / (max - min) as f32
                    };
                    bars = bars.child(
                        div()
                            .id(SharedString::from(format!("sample-{time}")))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .items_end()
                            .cursor_pointer()
                            .on_click(cx.listener(move |a, _, _, cx| {
                                a.trends.hovered = Some(time);
                                cx.notify();
                            }))
                            .tooltip(tooltip(
                                format!(
                                    "{} · {}{}",
                                    timestamp(time),
                                    format_bytes(point.used),
                                    if point.partial {
                                        " · 部分扫描"
                                    } else {
                                        ""
                                    }
                                ),
                                t,
                            ))
                            .child(
                                div()
                                    .w_full()
                                    .h(px(h))
                                    .rounded(px(3.))
                                    .bg(if !reliable(point) {
                                        t.warning
                                    } else if active.time == time {
                                        t.accent
                                    } else {
                                        t.accent_soft
                                    })
                                    .border_b_1()
                                    .border_color(t.accent),
                            ),
                    );
                }
                graph = graph
                    .child(bars)
                    .child(
                        row()
                            .justify_between()
                            .child(note(timestamp(rows[0].time), t))
                            .child(note(format!("{} 次扫描 · 按次排列", rows.len()), t))
                            .child(note(timestamp(last.time), t)),
                    )
                    .child(note(
                        format!(
                            "{} · {}{}{}",
                            timestamp(active.time),
                            format_bytes(active.used),
                            active
                                .avail
                                .map(|v| format!(" · 可用 {}", format_bytes(v)))
                                .unwrap_or_default(),
                            if active.partial {
                                " · 部分扫描"
                            } else {
                                ""
                            }
                        ),
                        t,
                    ));
            } else {
                graph = graph.child(note("此区间只有一次扫描。下次按 F5 重扫后可查看趋势。", t));
            }
            if let Some(tree) = &self.tree
                && tree.is_drive_root
                && let Some(drive) = self.drives.iter().find(|d| d.root == tree.root_path)
            {
                graph = graph.child(self.alert_view(drive.letter, drive.avail, t, cx));
            }
            pane = pane.child(graph);
        }
        pane.child(
            row()
                .justify_between()
                .child(
                    row().children([(false, "目录变化"), (true, "软件变化")].into_iter().map(
                        |(software, title)| {
                            btn(format!("trend-{title}"), title, t, cx, move |a, _| {
                                a.trends.software = software
                            })
                            .when(state.software == software, |b| primary(b, t))
                        },
                    )),
                )
                .child(btn("trend-impact", "清理成效 →", t, cx, |a, _| {
                    a.center(CleanupPage::History)
                })),
        )
    }
    pub(super) fn software_changes_view(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let Some((before, after)) = self.trends.software_pair() else {
            return column().child(note(
                "需要同一权限和范围内的两次可比软件统计。部分扫描只比较两次都完整读取的相同软件目录。",
                t,
            ));
        };
        let mut changes = software_changes(before, after);
        changes.sort_by_key(|(_, delta)| std::cmp::Reverse(*delta));
        let mut pane = column().child(note(
            format!(
                "{} → {} · 按软件占用变化排序",
                timestamp(before.time),
                timestamp(after.time)
            ),
            t,
        ));
        if before.partial || after.partial {
            pane = pane.child(
                note("部分扫描 · 只比较两次均完整读取且路径一致的软件。", t).text_color(t.warning),
            );
        }
        if changes.is_empty() {
            return pane.child(note("没有检测到软件占用变化。", t));
        }
        let largest = changes
            .iter()
            .map(|(_, d)| d.unsigned_abs())
            .max()
            .unwrap_or(1)
            .max(1);
        for (i, (name, delta)) in changes.into_iter().enumerate() {
            let index = self
                .insights
                .inventory
                .as_ref()
                .and_then(|inv| inv.usage.iter().position(|s| s.software == name));
            let color = if delta > 0 { t.warning } else { t.success };
            pane = pane.child(
                column()
                    .gap(px(4.))
                    .child(
                        row()
                            .justify_between()
                            .child(heading(name.clone(), t))
                            .child(heading(signed(delta), t).text_color(color)),
                    )
                    .child(meter(
                        delta.unsigned_abs() as f32 / largest as f32,
                        color,
                        t,
                    ))
                    .child(
                        row()
                            .justify_between()
                            .child(note(
                                format!(
                                    "{} → {}",
                                    format_bytes(*before.software.get(&name).unwrap_or(&0)),
                                    format_bytes(*after.software.get(&name).unwrap_or(&0))
                                ),
                                t,
                            ))
                            .when_some(index, |r, idx| {
                                r.child(btn(
                                    format!("trend-app-{i}"),
                                    "查看目录",
                                    t,
                                    cx,
                                    move |a, _| {
                                        a.insights.expanded = Some(idx);
                                        a.insights.show_unassigned = false;
                                        a.tab = MainTab::Software;
                                    },
                                ))
                            }),
                    ),
            );
        }
        pane
    }
}
