mod quota;
use super::*;
use space_ai::client::{DEFAULT_AUDIT_PROMPT, default_system_role};
use space_ai::provider::{AiProtocol, Currency};
use space_ai::store::{Density, PromptConfig, PromptProfile};

impl SpaceCleanerApp {
    pub(crate) fn render_settings(&self, t: AppleTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut tabs = seg_track(t).w_full();
        for (tab, title) in [
            (SettingsTab::AiService, "AI 服务"),
            (SettingsTab::Prompt, "Prompt 自定义"),
            (SettingsTab::Preferences, "外观与偏好"),
            (SettingsTab::Rules, "保护与忽略"),
        ] {
            tabs = tabs.child(
                seg_item(
                    format!("stab-{tab:?}"),
                    title,
                    self.settings_tab == tab,
                    t,
                    cx,
                    move |a, _| {
                        a.settings_tab = tab;
                        a.settings_feedback = None;
                    },
                )
                .flex_1()
                .text_center(),
            );
        }

        let content = match self.settings_tab {
            SettingsTab::AiService => self.render_settings_ai_tab(t, cx),
            SettingsTab::Prompt => self.render_settings_prompt_tab(t, cx),
            SettingsTab::Preferences => self.render_settings_prefs_tab(t, cx),
            SettingsTab::Rules => self.render_settings_rules_tab(t, cx),
        };

        let header = row()
            .flex_nowrap()
            .justify_between()
            .child(
                row()
                    .gap(px(8.))
                    .child(heading("⚙  设置", t).text_base())
                    .child(note("AI 服务 · Prompt · 外观与隐私 · 安全红线", t)),
            )
            .child(ghost("close-settings", "关闭  Esc", t, cx, |a, _| {
                a.close_settings()
            }));

        let footer = match self.settings_tab {
            SettingsTab::AiService => row()
                .justify_between()
                .child(note("修改 AI 配置或切换服务商需点击保存生效", t))
                .child(
                    row()
                        .child(btn("discard", "取消", t, cx, |a, _| a.close_settings()))
                        .child(primary(
                            btn("save", "保存全部配置", t, cx, |a, _| {
                                a.save_provider_settings()
                            }),
                            t,
                        )),
                ),
            SettingsTab::Prompt => row()
                .justify_between()
                .child(ghost(
                    "prompt-reset-all",
                    "恢复全部默认",
                    t,
                    cx,
                    |a, _| {
                        a.prompt_draft = PromptConfig::default();
                        a.set_settings_notice(
                            false,
                            "已重置草稿为默认 Prompt，点击「保存 Prompt」即可生效",
                        );
                    },
                ))
                .child(
                    row()
                        .child(btn("discard-prompt", "取消", t, cx, |a, _| {
                            a.close_settings()
                        }))
                        .child(primary(
                            btn("save-prompt", "保存 Prompt", t, cx, |a, _| {
                                a.save_prompt_settings()
                            }),
                            t,
                        )),
                ),
            SettingsTab::Preferences | SettingsTab::Rules => row()
                .justify_between()
                .child(note("当前页更改已即时保存并生效", t))
                .child(primary(
                    btn("done-settings", "完成", t, cx, |a, _| a.close_settings()),
                    t,
                )),
        };

        let popup_h = (self.viewport.1 - 74.).clamp(380., 680.);
        div()
            .id("settings-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_end()
            .justify_start()
            .pl(px(12.))
            .pb(px(if self.show_sidebar { 48. } else { 38. }))
            .pr(px(16.))
            .pt(px(16.))
            .bg(gpui::rgba(0x12162642))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|a, _, _, cx| {
                    a.close_settings();
                    cx.notify();
                }),
            )
            .child(
                card(t)
                    .id("settings-popover")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(px(640.))
                    .max_w(relative(0.96))
                    .h(px(popup_h))
                    .max_h(relative(0.94))
                    .p(px(16.))
                    .gap(px(10.))
                    .rounded(px(14.))
                    .border_color(t.border_strong)
                    .shadow_lg()
                    .child(header)
                    .child(tabs)
                    .child(content)
                    .when_some(self.settings_feedback.as_ref(), |el, (err, msg)| {
                        el.child(
                            note(msg.clone(), t)
                                .text_color(if *err { t.danger } else { t.success })
                                .max_h(px(60.))
                                .overflow_hidden(),
                        )
                    })
                    .child(footer),
            )
    }

    fn render_settings_ai_tab(&self, t: AppleTheme, cx: &mut Context<Self>) -> Stateful<Div> {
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

        let mut content = scroll("settings-ai-body")
            .p(px(2.))
            .gap(px(10.))
            .child(section_title("服务商预设", t))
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
            content = content.child(protocols).child(note(
                format!("填中转站地址和 Key 即可获取模型。只填域名会补 /{version}，自定义路径请填写到版本号。"),
                t,
            ));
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
            (ActiveField::ApiKey, "API Key", "仅在本机 DPAPI 加密保存"),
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
        content
    }

    fn render_settings_prompt_tab(&self, t: AppleTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut profiles = row();
        for profile in PromptProfile::ALL {
            profiles = profiles.child(
                btn(
                    format!("pprof-{profile:?}"),
                    profile.label(),
                    t,
                    cx,
                    move |a, _| {
                        a.prompt_draft.profile = profile;
                    },
                )
                .when(self.prompt_draft.profile == profile, |el| primary(el, t)),
            );
        }

        let safety_card = card(t)
            .bg(t.card_muted)
            .gap(px(4.))
            .child(heading("安全校验始终自动受控", t))
            .child(note(
                "无论如何自定义 Prompt，系统盘红线保护（如 C:\\Windows）与可点击清理动作（移入回收站 / 清理构建缓存 / 跨盘软链接 move_junction）都会在底层自动附加。",
                t,
            ));

        scroll("settings-prompt-body")
            .p(px(2.))
            .gap(px(12.))
            .child(
                card(t)
                    .gap(px(8.))
                    .child(section_title("分析风格预设", t))
                    .child(profiles)
                    .child(note(self.prompt_draft.profile.description(), t)),
            )
            .child(
                card(t)
                    .gap(px(6.))
                    .child(
                        row()
                            .justify_between()
                            .child(heading("系统级角色与分析风格", t))
                            .child(
                                row()
                                    .gap(px(4.))
                                    .child(link_btn(
                                        "fill-sys-template",
                                        "填入当前预设模板",
                                        t,
                                        cx,
                                        |a, _| {
                                            a.prompt_draft.system_custom =
                                                default_system_role(a.prompt_draft.profile)
                                                    .to_owned();
                                        },
                                    ))
                                    .when(!self.prompt_draft.system_custom.is_empty(), |r| {
                                        r.child(ghost("clear-sys-prompt", "清空", t, cx, |a, _| {
                                            a.prompt_draft.system_custom.clear();
                                        }))
                                    }),
                            ),
                    )
                    .child(note(
                        if self.prompt_draft.profile == PromptProfile::Custom {
                            "「自定义」模式下：非空内容将直接替代默认系统角色指令。"
                        } else {
                            "当前模式下：留空使用预设；填写后将作为补充指令追加给模型。"
                        },
                        t,
                    ))
                    .child(self.prompt_field(
                        ActiveField::SystemPrompt,
                        "例如：优先说明占用最大的 3 个目录，结论尽量一句话概括原因与风险…",
                        86.,
                        t,
                        cx,
                    )),
            )
            .child(
                card(t)
                    .gap(px(6.))
                    .child(
                        row()
                            .justify_between()
                            .child(heading("个人长期偏好 / 忌讳清单", t))
                            .when(!self.prompt_draft.extra_context.is_empty(), |r| {
                                r.child(ghost("clear-extra-prompt", "清空", t, cx, |a, _| {
                                    a.prompt_draft.extra_context.clear();
                                }))
                            }),
                    )
                    .child(note(
                        "每次整盘诊断、清理体检和右侧追问都会自动附带这些约束条件。",
                        t,
                    ))
                    .child(self.prompt_field(
                        ActiveField::ExtraContext,
                        "例如：我是 Rust/Python 开发者，保留 Docker 与 WSL，HuggingFace 模型优先建议建软链接迁往 D 盘",
                        70.,
                        t,
                        cx,
                    )),
            )
            .child(
                card(t)
                    .gap(px(6.))
                    .child(
                        row()
                            .justify_between()
                            .child(heading("「✦ AI 深度体检」自定义指令", t))
                            .child(
                                row()
                                    .gap(px(4.))
                                    .child(link_btn(
                                        "fill-audit-template",
                                        "填入默认体检指令",
                                        t,
                                        cx,
                                        |a, _| {
                                            a.prompt_draft.audit_prompt =
                                                DEFAULT_AUDIT_PROMPT.to_owned();
                                        },
                                    ))
                                    .when(!self.prompt_draft.audit_prompt.is_empty(), |r| {
                                        r.child(ghost("clear-audit-prompt", "恢复默认", t, cx, |a, _| {
                                            a.prompt_draft.audit_prompt.clear();
                                        }))
                                    }),
                            ),
                    )
                    .child(note(
                        "定制清理中心点击「✦ AI 深度体检」时发送的任务描述；留空则使用默认全面体检。",
                        t,
                    ))
                    .child(self.prompt_field(
                        ActiveField::AuditPrompt,
                        "留空则使用系统内置「系统垃圾 / 应用缓存 / 构建缓存 / 跨盘软链接迁移」深度体检指令…",
                        78.,
                        t,
                        cx,
                    )),
            )
            .child(safety_card)
    }

    fn render_settings_prefs_tab(&self, t: AppleTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut density = row();
        for (d, title) in [
            (Density::Comfortable, "舒适"),
            (Density::Standard, "标准"),
            (Density::Compact, "紧凑"),
        ] {
            density = density.child(
                btn(format!("density-{d:?}"), title, t, cx, move |a, _| {
                    a.persisted.prefs.density = d;
                    a.save_preferences();
                })
                .when(d == self.persisted.prefs.density, |el| primary(el, t)),
            );
        }

        let mut theme_row = row();
        for (mode, title) in [
            (ThemeMode::Light, "浅色外观"),
            (ThemeMode::Dark, "深色外观"),
        ] {
            theme_row = theme_row.child(
                btn(format!("theme-{mode:?}"), title, t, cx, move |a, _| {
                    if a.theme_mode != mode {
                        a.toggle_theme();
                    }
                })
                .when(self.theme_mode == mode, |el| primary(el, t)),
            );
        }

        let mut details = row();
        for preset in [
            DetailPreset::Coarse,
            DetailPreset::Balanced,
            DetailPreset::Fine,
        ] {
            details = details.child(
                btn(
                    format!("pref-detail-{preset:?}"),
                    preset.label(),
                    t,
                    cx,
                    move |a, _| a.detail = preset,
                )
                .when(self.detail == preset, |el| primary(el, t)),
            );
        }

        scroll("settings-prefs-body")
            .p(px(2.))
            .gap(px(12.))
            .child(
                card(t)
                    .gap(px(8.))
                    .child(section_title("外观与布局", t))
                    .child(row().child(label("界面主题", t).w(px(84.))).child(theme_row))
                    .child(row().child(label("信息密度", t).w(px(84.))).child(density))
                    .child(row().child(label("分布图细节", t).w(px(84.))).child(details)),
            )
            .child(
                card(t)
                    .gap(px(8.))
                    .child(section_title("隐私与 AI 交互安全", t))
                    .child(btn(
                        "privacy",
                        if self.persisted.prefs.share_paths {
                            "路径发送模式：发送完整本地路径（点击切换为脱敏）"
                        } else {
                            "路径发送模式：隐藏上级目录与用户名（推荐 · 点击切换）"
                        },
                        t,
                        cx,
                        |a, _| {
                            a.persisted.prefs.share_paths = !a.persisted.prefs.share_paths;
                            a.invalidate_analysis();
                            a.save_preferences();
                        },
                    ))
                    .child(btn(
                        "always-preview",
                        if self.assistant.preview_first {
                            "发送前预览：开（发给模型前先弹窗核对数据）"
                        } else {
                            "发送前预览：关（直接请求模型）"
                        },
                        t,
                        cx,
                        |a, _| {
                            a.assistant.preview_first = !a.assistant.preview_first;
                            a.persisted.prefs.preview_first = a.assistant.preview_first;
                            a.save_preferences();
                        },
                    ))
                    .child(note(
                        "即使开启完整路径模式，受硬红线或「保护与忽略」列表保护的目录也永远不会被模型推荐清理。",
                        t,
                    )),
            )
    }

    fn render_settings_rules_tab(&self, t: AppleTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut pane = scroll("settings-rules-body")
            .p(px(2.))
            .gap(px(12.))
            .child(
                card(t)
                    .bg(t.card_muted)
                    .gap(px(4.))
                    .child(heading("内置系统红线（不可关闭）", t))
                    .child(note(
                        "系统盘根目录、C:\\Windows、Program Files、引导与驱动核心文件、以及本软件备份/迁移库默认永久受保护。",
                        t,
                    )),
            );

        for protect in [true, false] {
            let list = if protect {
                &self.persisted.prefs.protected
            } else {
                &self.persisted.prefs.ignored
            };
            let title = if protect {
                "永久保护目录（AI 脱敏且禁止一切清理/迁移）"
            } else {
                "扫描忽略目录（跳过扫描，也不出现在清理建议）"
            };
            let mut section =
                card(t)
                    .gap(px(8.))
                    .child(row().justify_between().child(heading(title, t)).child(btn(
                        format!("add-policy-{protect}"),
                        if protect {
                            "+ 添加保护目录…"
                        } else {
                            "+ 添加忽略目录…"
                        },
                        t,
                        cx,
                        move |a, cx| a.add_policy_folder(protect, cx),
                    )));
            if list.is_empty() {
                section = section.child(note(
                    if protect {
                        "暂未添加自定义保护目录（可在分布图右键菜单或点右上角按钮添加）。"
                    } else {
                        "暂未添加忽略目录。"
                    },
                    t,
                ));
            } else {
                let mut rows = group_list(t);
                for (i, path) in list.iter().enumerate() {
                    rows = rows.child(
                        row()
                            .flex_nowrap()
                            .px(px(10.))
                            .py(px(6.))
                            .when(i > 0, |el| el.border_t_1().border_color(t.border))
                            .child(
                                label(path.display().to_string(), t)
                                    .text_ellipsis_middle()
                                    .flex_1(),
                            )
                            .child(ghost(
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
                section = section.child(rows);
            }
            pane = pane.child(section);
        }
        pane
    }
}
