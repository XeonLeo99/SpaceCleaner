use super::*;

impl SpaceCleanerApp {
    pub(crate) fn connection_draft(&self) -> ProviderConfig {
        let mut p = self.draft.clone();
        p.model = self.model_draft.trim().into();
        p.base_url = self.base_url_draft.trim().into();
        p
    }
    pub(crate) fn reset_catalog(&mut self) {
        self.cancel_provider_requests();
        self.show_model_picker = false;
        self.model_search.clear();
        self.settings_feedback = None;
        self.draft.available_models.clear();
    }
    pub(crate) fn load_billing(&mut self) {
        let p = self.connection_draft();
        let budget = if account(&p) == account(&self.persisted.provider) {
            self.persisted.provider.budget_limit.unwrap_or_default()
        } else {
            self.persisted
                .prefs
                .budgets
                .get(&account(&p))
                .map_or(0., |x| x.0)
        };
        self.budget_draft = format_budget_input(budget);
        self.load_rates();
    }
    pub(crate) fn load_rates(&mut self) {
        let p = self.connection_draft();
        let rate = self
            .persisted
            .prefs
            .tariffs
            .get(&tariff(&p))
            .copied()
            .or_else(|| {
                (tariff(&p) == tariff(&self.persisted.provider))
                    .then_some(self.persisted.provider.pricing)
            });
        self.draft.pricing = rate.unwrap_or_default();
        let Some(rate) =
            rate.filter(|r| r.enabled || r.input_per_million > 0. || r.output_per_million > 0.)
        else {
            self.prices = Default::default();
            return;
        };
        self.prices = [
            rate.input_per_million.to_string(),
            rate.output_per_million.to_string(),
            rate.cache_read_per_million.to_string(),
        ];
    }
    pub(crate) fn stop_models(&mut self) {
        self.models_epoch += 1;
        self.models_busy = false;
    }
    pub(crate) fn stop_balance(&mut self) {
        self.balance_epoch += 1;
        self.balance_busy = false;
    }
    pub(crate) fn cancel_provider_requests(&mut self) {
        self.stop_models();
        self.stop_balance();
    }
    pub(crate) fn close_settings(&mut self) {
        self.cancel_provider_requests();
        self.show_settings = false;
        self.active_field = ActiveField::None;
        self.show_model_picker = false;
        self.settings_feedback = None;
        self.model_search.clear();
        self.active_discovered_label = None;
        self.draft = self.persisted.provider.clone();
        self.api_key_draft = self.saved_key.clone();
        self.prompt_draft = self.persisted.prefs.prompt.clone();
    }
    pub(crate) fn open_settings(&mut self) {
        self.open_settings_tab(SettingsTab::AiService);
    }
    pub(crate) fn open_settings_tab(&mut self, tab: SettingsTab) {
        self.close_settings();
        self.show_quota = false;
        self.context_menu = None;
        self.show_settings = true;
        self.settings_tab = tab;
        self.draft_preset = self.persisted.active_preset_idx;
        self.load_draft(self.persisted.provider.clone(), self.saved_key.clone());
        self.prompt_draft = self.persisted.prefs.prompt.clone();
    }
    pub(crate) fn toggle_settings(&mut self) {
        if self.show_settings {
            self.close_settings();
        } else {
            self.open_settings_tab(self.settings_tab);
        }
    }
    pub(crate) fn save_prompt_settings(&mut self) {
        let mut cfg = self.persisted.clone();
        cfg.prefs.prompt = self.prompt_draft.clone();
        if let Err(e) = save_config(&cfg) {
            self.set_settings_notice(true, format!("Prompt 保存失败：{e}"));
            return;
        }
        self.persisted = cfg;
        self.invalidate_analysis();
        self.set_settings_notice(false, "Prompt 配置已保存并立即生效");
        self.set_notice("Prompt 配置已保存");
    }
    pub(crate) fn load_draft(&mut self, provider: ProviderConfig, key: String) {
        self.cancel_provider_requests();
        self.active_field = ActiveField::None;
        self.settings_feedback = None;
        self.model_draft = provider.model.clone();
        self.base_url_draft = provider.base_url.clone();
        self.api_key_draft = key;
        self.draft = provider;
        self.load_billing();
        self.model_search.clear();
        self.show_model_picker = false;
    }
    pub(crate) fn save_provider_settings(&mut self) {
        let provider = self.connection_draft();
        if let Err(err) = provider.endpoint(&self.api_key_draft) {
            self.set_settings_notice(true, err);
            return;
        }
        let Some(budget) = self
            .budget_draft
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|b| b.is_finite() && *b >= 0.)
        else {
            self.set_settings_notice(true, "预算必须为非负数，0 表示无限");
            return;
        };
        if self.model_draft.trim().is_empty() {
            self.set_settings_notice(true, "请先测试连接并选择模型，或手动填写模型 ID");
            return;
        }
        if budget > 0. && !provider.pricing.enabled {
            self.set_settings_notice(
                true,
                "此服务已设置预算，请启用当前模型的费用估算，或将预算改为 0",
            );
            return;
        }
        let mut cfg = self.persisted.clone();
        cfg.prefs.budgets.insert(
            account(&cfg.provider),
            (
                cfg.provider.budget_limit.unwrap_or_default(),
                cfg.spent_total,
            ),
        );
        cfg.active_preset_idx = self.draft_preset;
        cfg.provider = provider;
        cfg.provider.budget_limit = Some(budget);
        cfg.prefs.prompt = self.prompt_draft.clone();
        if cfg.provider.pricing.enabled {
            let Some(rate) =
                space_ai::provider::ModelPricing::parse(self.prices.each_ref().map(String::as_str))
            else {
                self.set_settings_notice(
                    true,
                    "请填写每百万 token 的输入和输出费率，缓存读取可留空；单价须为非负数",
                );
                return;
            };
            cfg.provider.pricing = rate;
            cfg.prefs.tariffs.insert(tariff(&cfg.provider), rate);
        } else {
            cfg.provider.pricing = Default::default();
            cfg.prefs.tariffs.remove(&tariff(&cfg.provider));
        }
        cfg.spent_total = cfg
            .prefs
            .budgets
            .get(&account(&cfg.provider))
            .map_or(0., |x| x.1);
        cfg.prefs
            .budgets
            .insert(account(&cfg.provider), (budget, cfg.spent_total));
        if !cfg.provider.available_models.contains(&cfg.provider.model) {
            cfg.provider
                .available_models
                .insert(0, cfg.provider.model.clone());
        }
        if let Err(e) = cfg
            .set_api_key_plaintext(&self.api_key_draft)
            .and_then(|_| save_config(&cfg))
        {
            self.set_settings_notice(true, format!("保存失败：{e}"));
            return;
        }
        if account(&cfg.provider) != account(&self.persisted.provider) {
            self.quota = QuotaTracker::new(cfg.provider.currency, QuotaSource::Unconfigured);
        }
        self.persisted = cfg;
        if self.assistant.preview.is_some() {
            self.invalidate_analysis();
        }
        self.saved_key = self.api_key_draft.trim().into();
        self.quota
            .set_local_budget(budget, self.persisted.spent_total);
        self.close_settings();
        self.set_notice("AI 配置已保存");
    }
    pub(crate) fn fetch_models(&mut self) {
        let provider = self.connection_draft();
        if let Err(err) = provider.endpoint(&self.api_key_draft) {
            self.set_settings_notice(true, err);
            return;
        }
        self.models_epoch += 1;
        let epoch = self.models_epoch;
        self.models_busy = true;
        self.settings_feedback = None;
        let key = self.api_key_draft.clone();
        let tx = self.async_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(AsyncAiMsg::Models(
                epoch,
                fetch_remote_models(&provider, &key).map_err(|e| e.to_string()),
            ));
        });
    }
    pub(crate) fn add_policy_folder(&self, protect: bool, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(if protect {
                "选择永久保护的目录".into()
            } else {
                "选择要忽略的目录".into()
            }),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    let list = if protect {
                        &mut app.persisted.prefs.protected
                    } else {
                        &mut app.persisted.prefs.ignored
                    };
                    if !overlaps(&path, list) {
                        list.push(path);
                        app.reset_policy();
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn trigger_balance_refresh(&mut self) {
        self.balance_epoch += 1;
        let epoch = self.balance_epoch;
        self.balance_busy = true;
        let draft = self.show_settings;
        let tx = self.async_tx.clone();
        let (provider, key) = if draft {
            let mut p = self.draft.clone();
            p.base_url = self.base_url_draft.trim().into();
            (p, self.api_key_draft.clone())
        } else {
            (self.persisted.provider.clone(), self.saved_key.clone())
        };
        std::thread::spawn(move || {
            let _ = tx.send(AsyncAiMsg::Balance(
                epoch,
                draft,
                query_remote_balance(&provider, &key).map_err(|e| e.to_string()),
            ));
        });
    }
}
