use super::*;

impl SpaceCleanerApp {
    pub(crate) fn render_settings(&self, t: AppleTheme, cx: &mut Context<Self>) -> Div {
        let mut content = scroll("settings-body").p(px(2.));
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
        content = content
            .child(layout)
            .child(note("外观和保护规则即时保存；AI 配置需点击保存。", t))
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
                content = content.child(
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
        content = content.child(btn(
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
                        a.draft_preset = idx;
                        a.active_discovered_label = None;
                        let mut cfg = ProviderConfig::from_preset(&PROVIDER_PRESETS[idx]);
                        cfg.budget_limit = Some(0.);
                        a.load_draft(cfg, String::new());
                    },
                )
                .when(
                    self.draft.id == preset.id && self.active_discovered_label.is_none(),
                    |el| primary(el, t),
                ),
            );
        }
        content = content
            .child(discovered)
            .child(heading("服务商预设", t))
            .child(presets);
        for (field, title, hint) in [
            (ActiveField::BaseUrl, "API 地址", "https://…"),
            (ActiveField::ApiKey, "API Key", "仅在本机加密保存"),
            (ActiveField::Model, "模型", "手动输入或从列表选择"),
            (ActiveField::Budget, "预算上限", "0 表示无限"),
            (ActiveField::InputPrice, "输入单价", "每百万 token"),
            (ActiveField::OutputPrice, "输出单价", "每百万 token"),
            (ActiveField::CachePrice, "缓存单价", "每百万 token"),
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
        content = content
            .child(effort)
            .child(note(
                format!(
                    "单价按每百万 token（{}）。预算为本地估算，耗尽后停止新请求，0 表示无限。",
                    self.draft.currency.symbol()
                ),
                t,
            ))
            .child(row().child(btn(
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
                        "本次 {} · 剩余 {}",
                        snap.format_session_cost(),
                        snap.format_remaining()
                    ),
                    t,
                ))
                .when_some(snap.remaining_ratio, |el, r| {
                    el.child(meter(r, t.quota_health_color(Some(r)), t))
                })
                .child(note(
                    format!(
                        "{} · {} 次请求 · {}",
                        snap.source_label,
                        snap.session_requests,
                        snap.format_session_tokens()
                    ),
                    t,
                ))
                .child(note(
                    format!(
                        "输入 {} · 输出 {} · 缓存命中 {:.0}%",
                        snap.session_input_tokens,
                        snap.session_output_tokens,
                        snap.cache_hit_percent.unwrap_or(0.)
                    ),
                    t,
                ))
                .when_some(self.settings_feedback.as_ref(), |el, (_, msg)| {
                    el.child(note(msg.clone(), t))
                })
                .child(
                    row()
                        .child(btn(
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
                        .child(btn("quota-settings", "模型设置", t, cx, |a, _| {
                            a.open_settings()
                        })),
                ),
        )
    }
}
