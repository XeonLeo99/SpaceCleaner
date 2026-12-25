use super::*;
use space_ai::provider::{AiProtocol, Currency};

impl SpaceCleanerApp {
    pub(crate) fn render_settings(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let mut preferences = column();
        use space_ai::store::Density;
        let mut layout = row().child(label("信息密度", t));
        for (d, title) in [
            (Density::Comfortable, "舒适"),
            (Density::Standard, "标准"),
            (Density::Compact, "紧凑"),
        ] {
            layout = layout.child(
                btn(title, title, t, cx, move |a, _| {
                    a.persisted.prefs.density = d;
                    a.save_preferences();
                })
                .when(d == self.persisted.prefs.density, |el| primary(el, t)),
            );
        }
        preferences = preferences
            .child(layout)
            .child(note(
                "外观、隐私和保护规则即时保存；服务商配置需点击保存。",
                t,
            ))
            .child(btn(
                "privacy",
                if self.persisted.prefs.share_paths {
                    "路径：发送完整路径 · 切换为脱敏"
                } else {
                    "路径：隐藏上级目录，保留文件名 · 切换为完整路径"
                },
                t,
                cx,
                |a, _| {
                    a.persisted.prefs.share_paths = !a.persisted.prefs.share_paths;
                    a.invalidate_analysis();
                    a.save_preferences();
                },
            ));
        for protect in [true, false] {
            let list = if protect {
                &self.persisted.prefs.protected
            } else {
                &self.persisted.prefs.ignored
            };
            for (i, path) in list.iter().enumerate() {
                preferences = preferences.child(
                    row()
                        .flex_nowrap()
                        .child(
                            label(
                                format!(
                                    "{} · {}",
                                    if protect { "保护" } else { "忽略" },
                                    path.display()
                                ),
                                t,
                            )
                            .text_ellipsis_middle()
                            .flex_1(),
                        )
                        .child(btn(
                            format!("remove-{protect}-{i}"),
                            "移除",
                            t,
                            cx,
                            move |a, _| {
                                let prefs = &mut a.persisted.prefs;
                                if protect {
                                    prefs.protected.remove(i);
                                } else {
                                    prefs.ignored.remove(i);
                                }
                                a.reset_policy();
                            },
                        )),
                );
            }
        }
        preferences = preferences.child(btn(
            "always-preview",
            if self.assistant.preview_first {
                "发送前预览：开"
            } else {
                "发送前预览：关"
            },
            t,
            cx,
            |a, _| {
                a.assistant.preview_first = !a.assistant.preview_first;
                a.persisted.prefs.preview_first = a.assistant.preview_first;
                a.save_preferences();
            },
        ));
        let mut discovered = row().child(note("本机配置", t)).child(btn(
            "discover",
            "检测并选择",
            t,
            cx,
            |a, _| a.discovered_providers = space_ai::discovery::discover_local_providers(),
        ));
        for (idx, item) in self.discovered_providers.iter().enumerate() {
            discovered = discovered.child(
                btn(
                    format!("source-{idx}"),
                    item.source_label.clone(),
                    t,
                    cx,
                    move |a, _| {
                        let source = a.discovered_providers[idx].clone();
                        a.load_draft(source.config, source.api_key);
                        a.active_discovered_label = Some(source.source_label);
                    },
                )
                .when(
                    self.active_discovered_label.as_ref() == Some(&item.source_label),
                    |el| primary(el, t),
                ),
            );
        }
        let mut presets = row();
        for (idx, preset) in PROVIDER_PRESETS.iter().enumerate() {
            presets = presets.child(
                btn(
                    format!("provider-{idx}"),
                    preset.name,
                    t,
                    cx,
                    move |a, _| {
                        if a.draft.id == preset.id && a.active_discovered_label.is_none() {
                            return;
                        }
                        a.draft_preset = idx;
                        a.active_discovered_label = None;
                        if a.persisted.provider.id == preset.id {
                            a.load_draft(a.persisted.provider.clone(), a.saved_key.clone());
                        } else {
                            a.load_draft(ProviderConfig::from_preset(preset), String::new());
                        }
                    },
                )
                .when(
                    self.draft.id == preset.id && self.active_discovered_label.is_none(),
                    |el| primary(el, t),
                ),
            );
        }
        let mut content = scroll("settings-body")
            .p(px(2.))
            .child(heading("服务商预设", t))
            .child(presets);
        if self.draft.id == "custom" {
            let mut protocols = row().child(label("接口协议", t));
            for proto in [
                AiProtocol::OpenAi,
                AiProtocol::OpenAiResponses,
                AiProtocol::Anthropic,
                AiProtocol::Gemini,
            ] {
                protocols = protocols.child(
                    btn(
                        format!("protocol-{proto:?}"),
                        proto.display_name(),
                        t,
                        cx,
                        move |a, _| {
                            if a.draft.protocol != proto {
                                a.reset_catalog();
                                a.draft.protocol = proto;
                                a.load_billing();
                            }
                        },
                    )
                    .when(proto == self.draft.protocol, |el| primary(el, t)),
                );
            }
            let version = if self.draft.protocol == AiProtocol::Gemini {
                "v1beta"
            } else {
                "v1"
            };
            content=content.child(protocols).child(note(format!("填中转站地址和 Key 即可获取模型。只填域名会补 /{version}，自定义路径请填写到版本号。"),t));
        }
        for (field, title, hint) in [
            (
                ActiveField::BaseUrl,
                "API 地址",
                if self.draft.protocol == AiProtocol::Gemini {
                    "https://example.com/v1beta"
                } else {
                    "https://example.com/v1"
                },
            ),
            (ActiveField::ApiKey, "API Key", "仅在本机加密保存"),
            (ActiveField::Model, "模型", "手动输入或从列表选择"),
        ] {
            content = content.child(
                row()
                    .flex_nowrap()
                    .child(label(title, t).w(px(90.)))
                    .child(self.field(field, hint, t, cx)),
            );
            if field == ActiveField::Model {
                content = content.child(
                    row()
                        .child(btn(
                            "model-picker",
                            if self.show_model_picker {
                                "收起模型"
                            } else {
                                "选择模型"
                            },
                            t,
                            cx,
                            |a, _| a.show_model_picker = !a.show_model_picker,
                        ))
                        .child(btn(
                            "fetch-models",
                            if self.models_busy {
                                "停止获取"
                            } else {
                                "测试连接并获取模型"
                            },
                            t,
                            cx,
                            |a, _| {
                                if a.models_busy {
                                    a.stop_models()
                                } else {
                                    a.fetch_models()
                                }
                            },
                        )),
                );
                if self.show_model_picker {
                    content = content.child(row().child(self.field(
                        ActiveField::ModelSearch,
                        "搜索模型…",
                        t,
                        cx,
                    )));
                    let mut list = column()
                        .id("models")
                        .max_h(px(144.))
                        .overflow_y_scroll()
                        .gap(px(2.));
                    let query = self.model_search.to_lowercase();
                    let mut count = 0;
                    for (i, model) in self
                        .draft
                        .available_models
                        .iter()
                        .enumerate()
                        .filter(|(_, m)| m.to_lowercase().contains(&query))
                    {
                        count += 1;
                        list = list.child(
                            btn(format!("model-{i}"), model.clone(), t, cx, move |a, _| {
                                a.model_draft = a.draft.available_models[i].clone();
                                a.load_rates();
                                a.show_model_picker = false;
                                a.model_search.clear();
                            })
                            .when(&self.model_draft == model, |el| primary(el, t)),
                        );
                    }
                    if count == 0 {
                        list = list.child(note("没有匹配的模型，可手动输入。", t));
                    }
                    content = content.child(list);
                }
            }
        }
        let mut effort = row().child(label("思考强度", t).w(px(90.)));
        for (i, value) in ReasoningEffort::ALL.iter().copied().enumerate() {
            effort = effort.child(
                btn(format!("effort-{i}"), value.label(), t, cx, move |a, _| {
                    a.draft.reasoning_effort = value
                })
                .when(value == self.draft.reasoning_effort, |el| primary(el, t)),
            );
        }
        content = content.child(effort).child(btn(
            "pricing-toggle",
            if self.draft.pricing.enabled {
                "费用估算：开 · 点击关闭"
            } else {
                "费用估算：关 · 默认只统计 token"
            },
            t,
            cx,
            |a, _| a.draft.pricing.enabled = !a.draft.pricing.enabled,
        ));
        if self.draft.pricing.enabled {
            let mut currency = row().child(note("每百万 token 的价格", t));
            for (unit, name) in [(Currency::Cny, "人民币 ¥"), (Currency::Usd, "美元 $")] {
                currency = currency.child(
                    btn(name, name, t, cx, move |a, _| {
                        if a.draft.currency != unit {
                            a.draft.currency = unit;
                            a.load_billing();
                            a.draft.pricing.enabled = true;
                        }
                    })
                    .when(unit == self.draft.currency, |el| primary(el, t)),
                );
            }
            content = content.child(currency).child(note(
                "按所选模型在服务商处的费率填写。转发倍率、套餐和阶梯定价请以账单为准。",
                t,
            ));
            for (field, title, hint) in [
                (ActiveField::InputPrice, "普通输入", "发给模型的内容"),
                (ActiveField::OutputPrice, "模型输出", "模型生成的内容"),
                (ActiveField::CachePrice, "缓存读取", "留空按普通输入计算"),
            ] {
                content = content.child(
                    row()
                        .flex_nowrap()
                        .child(label(title, t).w(px(90.)))
                        .child(self.field(field, hint, t, cx)),
                );
            }
        }
        if self.draft.pricing.enabled || self.budget_draft != "0" {
            content = content
                .child(
                    row()
                        .flex_nowrap()
                        .child(label("本地预算", t).w(px(90.)))
                        .child(self.field(ActiveField::Budget, "0 表示不限", t, cx)),
                )
                .child(note(
                    "金额预算需要当前模型的费率。用量不完整时不扣估算费用。",
                    t,
                ));
        }
        content = content.child(discovered);
        if self.draft.supports_remote_balance {
            content = content.child(row().child(btn(
                "test-balance",
                if self.balance_busy {
                    "停止查询"
                } else {
                    "查询草稿余额"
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
            )));
        }
        content = content.child(heading("外观与隐私", t)).child(preferences);
        overlay().child(
            modal(t)
                .h_full()
                .max_h(px(690.))
                .child(
                    row()
                        .justify_between()
                        .child(heading("设置 · AI 服务", t))
                        .child(btn(
                            "switch-theme",
                            if self.theme_mode == ThemeMode::Light {
                                "切换深色"
                            } else {
                                "切换浅色"
                            },
                            t,
                            cx,
                            |a, _| a.toggle_theme(),
                        )),
                )
                .child(content)
                .when_some(self.settings_feedback.as_ref(), |el, (err, msg)| {
                    el.child(
                        note(msg.clone(), t)
                            .text_color(if *err { t.danger } else { t.success })
                            .max_h(px(65.))
                            .overflow_hidden(),
                    )
                })
                .child(
                    row()
                        .justify_end()
                        .child(btn("discard", "取消", t, cx, |a, _| a.close_settings()))
                        .child(primary(
                            btn("save", "保存设置", t, cx, |a, _| {
                                a.save_provider_settings()
                            }),
                            t,
                        )),
                ),
        )
    }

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
                    format!("上次远程刷新：{}", super::inspector::age(ts)),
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
                            label(super::inspector::age(r.timestamp_secs), t)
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
