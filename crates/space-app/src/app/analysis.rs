use super::*;

impl SpaceCleanerApp {
    fn record_usage(
        &mut self,
        provider: &ProviderConfig,
        label: &str,
        usage: space_ai::quota::TokenUsage,
    ) {
        let cost = self.quota.record_request(
            provider.id.clone(),
            provider.model.clone(),
            label,
            usage,
            &provider.pricing,
            now_unix_secs(),
        );
        self.persisted.spent_total += cost;
        if let Some(last) = self.quota.records().last() {
            self.persisted.recent_records.push(last.clone());
            self.persisted.trim_records();
        }
        let _ = save_config(&self.persisted);
    }

    pub(crate) fn refresh_ai_preview_estimate(&mut self) {
        if let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) {
            let summary = build_ai_summary(
                tree,
                vals,
                self.view_root,
                10 * 1024 * 1024,
                25,
                25,
                self.changes.clone(),
            );
            self.ai_preview_tokens = Some(summary.estimated_prompt_tokens());
        }
    }

    pub(crate) fn current_diagnose_scope_label(&self) -> String {
        let Some(tree) = &self.tree else {
            return "磁盘".to_string();
        };
        if self.view_root == tree.root {
            tree.root_path.to_string_lossy().into_owned()
        } else {
            tree.nodes[self.view_root as usize].name.to_string()
        }
    }

    pub(crate) fn invalidate_analysis(&mut self) {
        self.detach_analysis();
        self.analysis_id += 1;
        self.analysis_target = None;
        self.ai_progress = None;
        self.ai_last_meta = None;
        self.ai_reply_text = None;
        self.show_result = false;
    }

    // Browsing does not switch inspector tabs. Replacing the scan only retires
    // node-bound actions, so an in-flight answer can still be read by path.
    pub(super) fn detach_analysis(&mut self) {
        if let Some(target) = &mut self.analysis_target {
            target.node = None;
        }
        self.ai_matches.clear();
        self.ai_manual.clear();
        self.ai_blocked_redlines = 0;
        self.ai_only = false;
        for item in &mut self.cleanup_items {
            if item.source == "AI + 本地规则" {
                item.source = "本地规则";
            }
        }
    }
    pub(crate) fn analyze(&mut self, id: u32, single: bool) {
        self.context_menu = None;
        if self.cleanup_busy || self.stale_tree || self.active_scan.is_some() {
            self.set_notice("请等待扫描或清理完成");
            return;
        }
        if self.ai_progress.is_some() {
            self.show_inspector = true;
            self.show_result = true;
            self.set_notice("已有分析进行中，可在右侧停止");
            return;
        }
        if self.saved_key.is_empty() || self.persisted.provider.model.trim().is_empty() {
            self.open_settings();
            self.set_settings_notice(true, "请先配置 AI 服务和模型");
            return;
        }
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return;
        };
        if tree.nodes[id as usize].is_pseudo() {
            return;
        }
        let target = tree.path_of(id);
        let tree = tree.clone();
        let vals = vals.clone();
        self.invalidate_analysis();
        let provider = self.persisted.provider.clone();
        let key = self.saved_key.clone();
        let changes = self.changes.clone();
        let tx = self.async_tx.clone();
        let request = self.analysis_id;
        self.analysis_target = Some(AnalysisTarget {
            path: target,
            node: Some(id),
            single,
        });
        self.show_inspector = true;
        self.show_result = true;
        self.ai_progress = Some(AiProgressState {
            detail: format!(
                "{} · {} · 思考 {}",
                provider.name,
                provider.model,
                provider.reasoning_effort.label()
            ),
            started: std::time::Instant::now(),
        });
        std::thread::spawn(move || {
            let result = if single {
                ask_about_node(
                    &provider,
                    &key,
                    &build_node_question_context(&tree, &vals, id),
                )
            } else {
                diagnose_disk(
                    &provider,
                    &key,
                    &build_ai_summary(&tree, &vals, id, 10 * 1024 * 1024, 25, 25, changes),
                )
            };
            let _ = tx.send(AsyncAiMsg::Analysis(
                request,
                Box::new(provider),
                result.map_err(|e| e.to_string()),
            ));
        });
    }
    pub(super) fn handle_async_ai_msg(&mut self, msg: AsyncAiMsg, cx: &mut Context<Self>) {
        match msg {
            AsyncAiMsg::Analysis(request, provider, result) => {
                if let Ok(ans) = &result
                    && provider.id == self.persisted.provider.id
                    && provider.currency == self.persisted.provider.currency
                {
                    self.record_usage(&provider, "空间分析", ans.usage);
                }
                if request != self.analysis_id {
                    return;
                }
                let (Some(target), Some(progress)) =
                    (self.analysis_target.as_ref(), self.ai_progress.take())
                else {
                    return;
                };
                let secs = progress.started.elapsed().as_secs_f32();
                let title = target.path.display().to_string();
                match result {
                    Ok(ans) => {
                        self.ai_last_meta = Some(format!(
                            "{secs:.1}s · {} · {}",
                            format_tokens(ans.usage.total_tokens()),
                            provider.model
                        ));
                        self.ai_reply_text = Some(ans.summary_markdown);
                        if let Some(id) = target.node {
                            self.ai_blocked_redlines = ans.blocked_redline_count;
                            self.accept_suggestions(id, ans.suggestions);
                            self.set_notice(format!(
                                "分析完成：{title} · {} 项低风险建议",
                                self.ai_matches.len()
                            ));
                        } else {
                            self.set_notice(format!("分析完成：{title} · 上次扫描，只读"));
                        }
                    }
                    Err(e) => {
                        self.ai_reply_text = Some(format!("### 请求失败\n\n{e}"));
                        self.set_notice("分析失败，请检查设置或重试");
                    }
                }
            }
            AsyncAiMsg::Models(epoch, result) => {
                if epoch != self.models_epoch {
                    return;
                }
                self.models_busy = false;
                match result {
                    Ok(models) => {
                        self.set_settings_notice(
                            false,
                            format!("连接成功 · {} 个模型", models.len()),
                        );
                        self.draft.available_models = models;
                        self.show_model_picker = true;
                        self.model_search.clear();
                        self.active_field = ActiveField::None;
                    }
                    Err(e) => self.set_settings_notice(true, e),
                }
            }
            AsyncAiMsg::Balance(epoch, draft, result) => {
                if epoch != self.balance_epoch {
                    return;
                }
                self.balance_busy = false;
                match result {
                    Ok(b) => {
                        if !draft {
                            self.quota
                                .update_remote_balance(b.remaining, b.total, now_unix_secs());
                        }
                        self.set_settings_notice(false, format!("{}：{:.2}", b.note, b.remaining));
                    }
                    Err(e) => self.set_settings_notice(true, e),
                }
            }
            AsyncAiMsg::ElevationDone(res) => {
                self.elev_busy = false;
                match res {
                    Ok(()) => cx.quit(),
                    Err(e) => self.set_notice(e),
                }
            }
            AsyncAiMsg::BackupOpDone {
                result,
                backups,
                drives,
            } => {
                self.after_cleanup(drives, backups);
                self.set_notice(result.unwrap_or_else(|e| format!("备份操作失败：{e}")));
            }
            AsyncAiMsg::CleanupDone(report, drives, backups) => {
                let mut ok = 0;
                for outcome in &report.outcomes {
                    if outcome.ok {
                        ok += 1;
                        self.cleanup_items.retain(|i| i.path != outcome.path);
                    }
                }
                let msg = format!(
                    "完成 {ok}/{} 项 · 实测释放 {}",
                    report.outcomes.len(),
                    format_bytes(report.total_freed_bytes)
                );
                self.cleanup_history.insert(0, report);
                self.cleanup_history.truncate(20);
                self.center(CleanupPage::History);
                self.after_cleanup(drives, backups);
                self.set_notice(msg);
            }
        }
    }
}
