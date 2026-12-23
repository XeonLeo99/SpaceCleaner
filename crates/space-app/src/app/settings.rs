use super::*;

impl SpaceCleanerApp {
    pub(crate) fn load_rates(&mut self) {
        let mut p = self.draft.clone();
        p.model = self.model_draft.trim().into();
        p.base_url = self.base_url_draft.trim().into();
        let rate = self
            .persisted
            .prefs
            .tariffs
            .get(&tariff(&p))
            .copied()
            .unwrap_or(p.pricing);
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
    }
    pub(crate) fn open_settings(&mut self) {
        self.close_settings();
        self.show_quota = false;
        self.context_menu = None;
        self.show_settings = true;
        self.draft_preset = self.persisted.active_preset_idx;
        self.load_draft(self.persisted.provider.clone(), self.saved_key.clone());
    }
    pub(crate) fn load_draft(&mut self, provider: ProviderConfig, key: String) {
        self.cancel_provider_requests();
        self.active_field = ActiveField::None;
        self.settings_feedback = None;
        self.model_draft = provider.model.clone();
        self.base_url_draft = provider.base_url.clone();
        self.api_key_draft = key;
        self.budget_draft = format_budget_input(provider.budget_limit.unwrap_or(0.));
        self.draft = provider;
        if let Some((amount, _)) = self.persisted.prefs.budgets.get(&account(&self.draft)) {
            self.budget_draft = amount.to_string();
        }
        self.load_rates();
        self.model_search.clear();
        self.show_model_picker = false;
    }
    pub(crate) fn save_provider_settings(&mut self) {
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
            self.set_settings_notice(true, "请填写模型名称");
            return;
        }
        if let Err(err) = space_ai::provider::validate_endpoint(
            self.draft.protocol,
            &self.base_url_draft,
            &self.api_key_draft,
        ) {
            self.set_settings_notice(true, err);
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
        cfg.provider = self.draft.clone();
        cfg.provider.budget_limit = Some(budget);
        cfg.provider.model = self.model_draft.trim().into();
        cfg.provider.base_url = self.base_url_draft.trim().into();
        let [Some(input), Some(output), Some(cache)] = self.prices.each_ref().map(|v| {
            v.trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n >= 0.)
        }) else {
            self.set_settings_notice(true, "模型单价必须为非负数");
            return;
        };
        cfg.provider.pricing = space_ai::provider::ModelPricing {
            input_per_million: input,
            output_per_million: output,
            cache_read_per_million: cache,
        };
        cfg.prefs
            .tariffs
            .insert(tariff(&cfg.provider), cfg.provider.pricing);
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
        self.models_epoch += 1;
        let epoch = self.models_epoch;
        self.models_busy = true;
        let mut provider = self.draft.clone();
        provider.base_url = self.base_url_draft.trim().into();
        let key = self.api_key_draft.clone();
        let tx = self.async_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(AsyncAiMsg::Models(
                epoch,
                fetch_remote_models(&provider, &key).map_err(|e| e.to_string()),
            ));
        });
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
