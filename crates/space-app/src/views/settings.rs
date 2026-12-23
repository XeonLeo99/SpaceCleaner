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
        let snap = self.quota.snapshot();
        let p = &self.persisted.provider;
        overlay().child(
            modal(t)
                .max_w(px(440.))
                .child(
                    row()
                        .justify_between()
                        .child(heading("AI 用量与额度", t))
                        .child(btn("close-quota", "关闭", t, cx, |a, _| {
                            a.show_quota = false
                        })),
                )
                .child(note(format!("{} · {}", p.name, p.model), t))
                .child(note(format!("思考强度：{}", p.reasoning_effort.label()), t))
                .child(heading(
                    format!(
                        "本次 {} 次请求 · {}",
                        snap.session_requests,
                        snap.format_session_tokens()
                    ),
                    t,
                ))
                .when(snap.session_requests > snap.unpriced_requests, |el| {
                    el.child(note(snap.format_session_cost(), t))
                })
                .when(snap.unpriced_requests > 0, |el| {
                    el.child(note(
                        format!(
                            "{} 次仅统计用量（未设费率、缺少用量或有额外缓存写入）",
                            snap.unpriced_requests
                        ),
                        t,
                    ))
                })
                .when(!snap.is_unlimited, |el| {
                    el.child(note(
                        format!("{} · {}", snap.source_label, snap.format_remaining()),
                        t,
                    ))
                })
                .when_some(
                    snap.remaining_ratio
                        .filter(|_| !snap.is_unlimited && snap.total_amount.is_some()),
                    |el, r| el.child(meter(r, t.quota_health_color(Some(r)), t)),
                )
                .child(note(
                    format!(
                        "输入 {}（含缓存命中 {}）· 输出 {}",
                        snap.session_input_tokens,
                        snap.session_cache_read_tokens,
                        snap.session_output_tokens,
                    ),
                    t,
                ))
                .when_some(self.settings_feedback.as_ref(), |el, (_, msg)| {
                    el.child(note(msg.clone(), t))
                })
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
                        .child(btn("quota-settings", "模型设置", t, cx, |a, _| {
                            a.open_settings()
                        })),
                ),
        )
    }
}
