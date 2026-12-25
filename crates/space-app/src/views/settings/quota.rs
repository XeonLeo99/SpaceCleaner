use super::super::*;

impl SpaceCleanerApp {
    pub(crate) fn render_quota(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        use space_ai::quota::{UsageAnalytics, UsageRange, format_tokens};
        use space_core::model::now_unix_secs;

        let snap = self.quota.snapshot();
        let p = &self.persisted.provider;
        let now = now_unix_secs();
        let records = match self.quota_range {
            UsageRange::Session => self.quota.records(),
            UsageRange::Last24Hours | UsageRange::Last7Days | UsageRange::All => {
                &self.persisted.recent_records
            }
        };
        let analytics = UsageAnalytics::summarize(records, now, self.quota_range);

        let mut range_seg = seg_track(t);
        for range in UsageRange::ALL.iter().copied() {
            range_seg = range_seg.child(seg_item(
                format!("qrange-{range:?}"),
                range.label(),
                self.quota_range == range,
                t,
                cx,
                move |a, _| a.quota_range = range,
            ));
        }

        let cache_tone = |pct: Option<f64>| -> gpui::Rgba {
            match pct {
                Some(v) if v >= 60.0 => t.success,
                Some(v) if v >= 25.0 => t.warning,
                _ => t.text_secondary,
            }
        };

        let mut body = scroll(format!("quota-body-{:?}", self.quota_range))
            .p(px(2.))
            .gap(px(10.));

        // Quota / Budget health card
        let health_color = t.quota_health_color(snap.remaining_ratio);
        let mut quota_card = card(t).child(
            row()
                .justify_between()
                .child(heading(format!("{} · {}", p.name, p.model), t))
                .child(label(
                    format!("思考强度：{}", p.reasoning_effort.label()),
                    t,
                )),
        );
        if snap.is_unlimited {
            quota_card = quota_card.child(
                row()
                    .justify_between()
                    .child(note("额度模式：本地不限额度（仅统计 Token 与估算费用）", t))
                    .when(snap.session_requests > snap.unpriced_requests, |r| {
                        r.child(label(snap.format_session_cost(), t).text_color(t.accent))
                    }),
            );
        } else {
            let pct_text = snap
                .remaining_ratio
                .map(|r| format!("{:.1}%", r * 100.0))
                .unwrap_or_default();
            let total_text = snap
                .total_amount
                .map(|tot| format!(" / {}{:.2}", snap.currency.symbol(), tot))
                .unwrap_or_default();
            quota_card = quota_card.child(
                row()
                    .justify_between()
                    .child(heading(
                        format!(
                            "{}：{}{}",
                            snap.source_label,
                            snap.format_remaining(),
                            total_text
                        ),
                        t,
                    ))
                    .when(!pct_text.is_empty(), |r| {
                        r.child(
                            label(pct_text, t)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(health_color),
                        )
                    }),
            );
            if let Some(r) = snap.remaining_ratio {
                quota_card = quota_card.child(meter(r, health_color, t));
            }
            if let Some(ts) = snap.refreshed_at_secs {
                quota_card = quota_card.child(note(
                    format!("上次远程刷新：{}", crate::views::inspector::age(ts)),
                    t,
                ));
            }
        }
        body = body.child(quota_card);

        // 3 Powertools-style KPI metric cards
        let speed_sub = match (analytics.avg_ttft_ms, analytics.avg_decode_tps) {
            (Some(ttft), Some(tps)) => {
                format!("首字 {:.1}s · 均速 {:.1} tok/s", ttft as f64 / 1000.0, tps)
            }
            (None, Some(tps)) => format!("均速 {:.1} tok/s", tps),
            (Some(ttft), None) => format!("平均首字 {:.1}s", ttft as f64 / 1000.0),
            (None, None) => "暂无耗时明细".into(),
        };
        let peak_sub = analytics
            .peak_decode_tps
            .map(|p| format!("峰值 {:.1} tok/s", p))
            .unwrap_or_else(|| "按实际返回计速".into());

        let token_title = format!(
            "{}{}",
            if analytics.has_estimated { "约 " } else { "" },
            format_tokens(analytics.total_tokens())
        );
        let cache_str = analytics
            .cache_hit_percent
            .map(|v| format!("缓存命中 {:.1}%", v))
            .unwrap_or_else(|| "暂无缓存命中".into());
        let io_detail = if analytics.reasoning_tokens > 0 {
            format!(
                "输入 {} · 输出 {} · 思考 {}",
                format_tokens(analytics.total_input()),
                format_tokens(analytics.output_tokens),
                format_tokens(analytics.reasoning_tokens),
            )
        } else {
            format!(
                "输入 {} · 输出 {}",
                format_tokens(analytics.total_input()),
                format_tokens(analytics.output_tokens),
            )
        };

        let cost_title = if analytics.cost_by_currency.is_empty() {
            "未计价".into()
        } else {
            analytics
                .cost_by_currency
                .iter()
                .map(|(cur, val)| format!("{}{:.4}", cur.symbol(), val))
                .collect::<Vec<_>>()
                .join(" + ")
        };
        let priced = analytics
            .requests
            .saturating_sub(analytics.unpriced_requests);
        let cost_sub = if analytics.requests == 0 {
            "尚无请求记录".into()
        } else if analytics.unpriced_requests == 0 {
            format!("全部 {priced} 次已按费率估算")
        } else {
            format!(
                "已估 {priced}/{} 次（{} 次未设费率或缺失用量）",
                analytics.requests, analytics.unpriced_requests
            )
        };

        body = body.child(
            row()
                .flex_nowrap()
                .gap(px(8.))
                .w_full()
                .child(
                    card(t)
                        .flex_1()
                        .gap(px(3.))
                        .child(label("请求与速度", t).text_color(t.text_tertiary))
                        .child(heading(format!("{} 次", analytics.requests), t).text_lg())
                        .child(note(speed_sub, t))
                        .child(label(peak_sub, t).text_color(t.text_tertiary)),
                )
                .child(
                    card(t)
                        .flex_1()
                        .gap(px(3.))
                        .child(label("Token 与缓存", t).text_color(t.text_tertiary))
                        .child(heading(token_title, t).text_lg())
                        .child(label(io_detail, t))
                        .child(
                            label(cache_str, t)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(cache_tone(analytics.cache_hit_percent)),
                        ),
                )
                .child(
                    card(t)
                        .flex_1()
                        .gap(px(3.))
                        .child(label("估算费用", t).text_color(t.text_tertiary))
                        .child(heading(cost_title, t).text_lg())
                        .child(note(cost_sub, t)),
                ),
        );

        // Model Breakdown Table (Powertools model statistics style)
        if !analytics.by_model.is_empty() {
            let mut tbl = group_list(t).w_full().child(
                row()
                    .flex_nowrap()
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .gap(px(8.))
                    .bg(t.toolbar_bg)
                    .border_b_1()
                    .border_color(t.border_strong)
                    .child(
                        label("模型", t)
                            .flex_1()
                            .font_weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .child(
                        label("次数", t)
                            .w(px(36.))
                            .text_right()
                            .font_weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .child(
                        label("Token", t)
                            .w(px(72.))
                            .text_right()
                            .font_weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .child(
                        label("缓存命中", t)
                            .w(px(64.))
                            .text_right()
                            .font_weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .child(
                        label("速度/TTFT", t)
                            .w(px(88.))
                            .text_right()
                            .font_weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .child(
                        label("费用", t)
                            .w(px(68.))
                            .text_right()
                            .font_weight(gpui::FontWeight::SEMIBOLD),
                    ),
            );
            for (idx, m) in analytics.by_model.iter().enumerate() {
                let speed = match (m.avg_decode_tps, m.avg_ttft_ms) {
                    (Some(tps), Some(ttft)) => format!("{tps:.0}/s · {:.1}s", ttft as f64 / 1000.0),
                    (Some(tps), None) => format!("{tps:.1} tok/s"),
                    (None, Some(ttft)) => format!("TTFT {:.1}s", ttft as f64 / 1000.0),
                    (None, None) => "-".into(),
                };
                let hit = m
                    .cache_hit_percent
                    .map(|v| format!("{v:.1}%"))
                    .unwrap_or_else(|| "-".into());
                let cost = match m.currency {
                    Some(cur) if m.requests > m.unpriced_requests => {
                        format!("{}{:.4}", cur.symbol(), m.cost)
                    }
                    _ => "-".into(),
                };
                tbl = tbl.child(
                    row()
                        .flex_nowrap()
                        .w_full()
                        .px(px(10.))
                        .py(px(6.))
                        .gap(px(8.))
                        .when(idx > 0, |el| el.border_t_1().border_color(t.border))
                        .child(
                            label(m.model.clone(), t)
                                .flex_1()
                                .text_color(t.text)
                                .text_ellipsis_middle(),
                        )
                        .child(label(m.requests.to_string(), t).w(px(36.)).text_right())
                        .child(
                            label(format_tokens(m.total_tokens), t)
                                .w(px(72.))
                                .text_right(),
                        )
                        .child(
                            label(hit, t)
                                .w(px(64.))
                                .text_right()
                                .text_color(cache_tone(m.cache_hit_percent)),
                        )
                        .child(label(speed, t).w(px(88.)).text_right())
                        .child(label(cost, t).w(px(68.)).text_right()),
                );
            }
            body = body.child(section_title("模型统计", t)).child(tbl);
        }

        // Recent Request Events
        let recent: Vec<_> = records
            .iter()
            .filter(|r| self.quota_range.includes(r.timestamp_secs, now))
            .rev()
            .take(8)
            .collect();
        if !recent.is_empty() {
            let mut events = group_list(t).w_full();
            for (idx, r) in recent.into_iter().enumerate() {
                let hit = r
                    .usage
                    .cache_hit_percent()
                    .map(|v| format!(" · 缓存 {v:.0}%"))
                    .unwrap_or_default();
                let spd = r
                    .usage
                    .decode_tps()
                    .map(|v| format!(" · {v:.1} tok/s"))
                    .unwrap_or_default();
                let cost = r
                    .estimated_cost
                    .map(|c| format!("{}{c:.4}", r.currency.symbol()))
                    .unwrap_or_else(|| "未计价".into());
                events = events.child(
                    row()
                        .flex_nowrap()
                        .w_full()
                        .px(px(10.))
                        .py(px(6.))
                        .gap(px(8.))
                        .when(idx > 0, |el| el.border_t_1().border_color(t.border))
                        .child(
                            label(crate::views::inspector::age(r.timestamp_secs), t)
                                .w(px(58.))
                                .flex_shrink_0(),
                        )
                        .child(
                            label(format!("{} · {}", r.label, r.model), t)
                                .flex_1()
                                .text_color(t.text)
                                .text_ellipsis_middle(),
                        )
                        .child(
                            label(
                                format!("{}{hit}{spd}", format_tokens(r.usage.total_tokens())),
                                t,
                            )
                            .flex_shrink_0(),
                        )
                        .child(label(cost, t).w(px(62.)).text_right().flex_shrink_0()),
                );
            }
            body = body
                .child(section_title("最近请求（最多显示 8 条）", t))
                .child(events);
        } else {
            body = body.child(
                card(t).child(note("该时间范围内暂无 AI 请求记录，发起分析或对话后将实时统计首字延迟、缓存命中率与生成速度。", t)),
            );
        }

        overlay().child(
            modal(t)
                .h_full()
                .max_w(px(640.))
                .max_h(px(680.))
                .child(
                    row()
                        .justify_between()
                        .child(heading("✦ AI 用量与额度", t))
                        .child(btn("close-quota", "关闭", t, cx, |a, _| {
                            a.show_quota = false
                        })),
                )
                .child(range_seg)
                .child(body)
                .when_some(self.settings_feedback.as_ref(), |el, (err, msg)| {
                    el.child(note(msg.clone(), t).text_color(if *err {
                        t.danger
                    } else {
                        t.success
                    }))
                })
                .child(
                    row()
                        .justify_between()
                        .child(
                            row()
                                .when(p.supports_remote_balance, |el| {
                                    el.child(btn(
                                        "balance",
                                        if self.balance_busy {
                                            "取消查询"
                                        } else {
                                            "刷新余额"
                                        },
                                        t,
                                        cx,
                                        |a, _| {
                                            if a.balance_busy {
                                                a.stop_balance()
                                            } else {
                                                a.trigger_balance_refresh()
                                            }
                                        },
                                    ))
                                })
                                .child(btn(
                                    "quota-settings",
                                    "模型与费率设置",
                                    t,
                                    cx,
                                    |a, _| a.open_settings(),
                                )),
                        )
                        .child(note("历史统计基于本机最近 100 次请求", t)),
                ),
        )
    }
}
