use super::*;

impl SpaceCleanerApp {
    pub(crate) fn invalidate_analysis(&mut self) {
        if let Some(p) = self.ai_progress.take() {
            p.cancel.stop();
        }
        self.detach_analysis();
        self.analysis_id += 1;
        self.analysis_target = None;
        self.show_result = false;
        self.assistant.reset_view();
    }

    // Browsing does not switch inspector tabs. Replacing the scan only retires
    // node-bound actions, so an in-flight answer can still be read by path.
    pub(super) fn detach_analysis(&mut self) {
        if let Some(target) = &mut self.analysis_target {
            target.node = None;
        }
        if self.assistant.preview.take().is_some() {
            self.assistant.error = Some("扫描范围已改变，请重新生成发送预览".into());
        }
        self.explorer.ai.clear();
        self.ai_matches.clear();
        self.assistant.filtered = 0;
        self.assistant.local_review.clear();
        self.assistant.dismissed.clear();
        self.ai_manual.clear();
        self.ai_blocked_redlines = 0;
        self.ai_only = false;
        for item in &mut self.cleanup_items {
            if item.source == "AI + 本地规则" {
                item.source = "本地规则";
            }
        }
    }
    pub(super) fn handle_async_ai_msg(&mut self, msg: AsyncAiMsg, cx: &mut Context<Self>) {
        match msg {
            AsyncAiMsg::Timeline(tree, result) => self.update_timeline(tree, result),
            AsyncAiMsg::Period(epoch, result) => self.finish_period(epoch, result),
            AsyncAiMsg::DriveHistory(letter, rows) => {
                self.trends.home.entry(letter).or_insert(rows);
            }
            AsyncAiMsg::CleanupRejected(err) => {
                self.cleanup_busy = false;
                self.close_pending = false;
                let _ = std::fs::remove_file(
                    space_core::elevation::app_data_dir().join("operation.pending"),
                );
                self.set_notice(err);
            }
            AsyncAiMsg::Analysis(event) => self.on_assistant_event(*event),
            AsyncAiMsg::Models(epoch, result) => {
                if epoch != self.models_epoch {
                    return;
                }
                self.models_busy = false;
                match result {
                    Ok(models) => {
                        if self.model_draft.trim().is_empty() && models.len() == 1 {
                            self.model_draft = models[0].clone();
                            self.load_rates();
                        }
                        self.set_settings_notice(
                            false,
                            format!("连接成功 · {} 个模型，请确认所用模型后保存", models.len()),
                        );
                        self.draft.available_models = models;
                        self.show_model_picker = true;
                        self.model_search.clear();
                        self.active_field = ActiveField::None;
                    }
                    Err(e) => self.set_settings_notice(
                        true,
                        format!("若中转站不提供模型列表，可手填模型 ID。{e}"),
                    ),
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
                        let currency = if draft {
                            self.draft.currency
                        } else {
                            self.persisted.provider.currency
                        };
                        self.set_settings_notice(
                            false,
                            format!("{}：{}{:.2}", b.note, currency.symbol(), b.remaining),
                        );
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
                let restored = result.as_ref().is_ok_and(|msg| msg.starts_with("已恢复"));
                self.after_cleanup(restored, drives, backups);
                self.set_notice(result.unwrap_or_else(|e| format!("备份操作失败：{e}")));
            }
            AsyncAiMsg::JunctionOpDone {
                result,
                junctions,
                drives,
            } => {
                self.junctions = junctions;
                let backups = self.backups.clone();
                let restored = result.is_ok();
                self.after_cleanup(restored, drives, backups);
                self.set_notice(result.unwrap_or_else(|e| format!("软链接迁回失败：{e}")));
            }
            AsyncAiMsg::RecycleListed(epoch, result) => self.recycle.install(epoch, result),
            AsyncAiMsg::RecycleOpDone {
                result,
                entries,
                permanent,
                drives,
                delta,
            } => self.finish_recycle(result, entries, permanent, drives, delta),
            AsyncAiMsg::CleanupDone(report, drives, backups) => {
                let impact = self.impact.record(&report, &drives);
                let ok = report.outcomes.iter().filter(|o| o.ok).count();
                let measurement = match (Self::recycled_bytes(&report), Self::measured_net(&report))
                {
                    (Some(bytes), _) => {
                        format!("已移入回收站约 {}，仍占用磁盘空间", format_bytes(bytes))
                    }
                    (_, Some(n)) => format!(
                        "可用空间 {}{}",
                        if n >= 0 { "+" } else { "−" },
                        format_bytes(n.unsigned_abs().min(u64::MAX as u128) as u64)
                    ),
                    (_, None) => "未测得可用空间变化".into(),
                };
                let msg = format!("完成 {ok}/{} 项 · {measurement}", report.outcomes.len());
                self.cleanup_history.insert(0, report);
                self.cleanup_history.truncate(20);
                let save = write_private("cleanup.dat", &self.cleanup_history);
                self.after_cleanup(false, drives, backups);
                if let Some(last) = self.cleanup_history.first().cloned() {
                    self.prune_cleaned_in_memory(&last.outcomes);
                }
                self.set_notice(msg);
                if let Err(e) = save.and(impact) {
                    self.set_notice(format!("清理记录保存失败：{e}"));
                }
            }
        }
        if self.quit_when_done && !self.cleanup_busy {
            cx.quit();
        }
    }
}
