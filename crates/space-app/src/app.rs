use crate::theme::{AppleTheme, ThemeMode};
use crate::treemap::TreemapState;
use gpui::{
    ClipboardItem, Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ScrollEvent, Window, div, prelude::*,
};
use space_ai::cleaner::{
    BackupManifest, CleanupActionKind, CleanupBatchReport, CleanupJobItem, OfficialCmd,
    delete_backup, detect_running_blockers, execute_cleanup_batch, list_backups, restore_backup,
    safe_recycle_path,
};
use space_ai::client::{
    AiAnalysisResult, RemoteBalanceResult, ask_about_node, diagnose_disk, fetch_remote_models,
    query_remote_balance,
};
use space_ai::context::{build_ai_summary, build_node_question_context};
use space_ai::discovery::{DiscoveredProvider, discover_local_providers};
use space_ai::provider::{PROVIDER_PRESETS, ProviderConfig, ReasoningEffort};
use space_ai::quota::{QuotaSource, QuotaTracker, format_tokens};
use space_ai::rules::{QuickScanReport, RiskTier, check_hard_redline, quick_scan_tree};
use space_ai::store::{PersistedConfig, load_config, save_config};
use space_core::dupes::{
    DupProgress, DuplicateGroup, collect_candidates, find_duplicates,
};
use space_core::elevation::{is_elevated, relaunch_as_admin};
use space_core::filter::{Filter, PRESET_FILTERS};
use space_core::history::{
    FolderChange, capture_snapshot, compute_changes, list_snapshots, load_snapshot, save_snapshot,
};
use space_core::layout::{ItemKind, hit_test};
use space_core::model::{
    DriveInfo, SizeMode, Tree, Values, format_bytes, list_windows_drives, now_unix_secs,
    open_file_default, open_in_explorer, show_file_properties,
};
use space_core::scan::{ScanProgress, ScanResult, scan_path_with_options};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MainTab {
    Treemap,
    Ranking,
    Changes,
    Dupes,
    Cleanup,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DetailPreset {
    Coarse,
    Balanced,
    Fine,
}

impl DetailPreset {
    pub(crate) fn min_box(self) -> f32 {
        match self {
            Self::Coarse => 22.0,
            Self::Balanced => 12.0,
            Self::Fine => 6.0,
        }
    }

    pub(crate) fn max_depth(self) -> u32 {
        match self {
            Self::Coarse => 3,
            Self::Balanced => 4,
            Self::Fine => 6,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Coarse => "简洁",
            Self::Balanced => "均衡",
            Self::Fine => "精细",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ActiveField {
    None,
    Filter,
    BaseUrl,
    ApiKey,
    Model,
    Budget,
}

#[derive(Clone, Debug)]
pub(crate) struct SelectableCleanupItem {
    pub(crate) path: String,
    pub(crate) bytes: u64,
    pub(crate) tier: RiskTier,
    pub(crate) title: String,
    pub(crate) side_effect: String,
    pub(crate) source: &'static str,
    pub(crate) action: CleanupActionKind,
    pub(crate) selected: bool,
}

pub(crate) struct ActiveScan {
    pub(crate) target: PathBuf,
    pub(crate) progress: Arc<ScanProgress>,
    pub(crate) rx: Receiver<ScanResult>,
}

pub(crate) struct ActiveDupes {
    pub(crate) progress: Arc<DupProgress>,
    pub(crate) rx: Receiver<Vec<DuplicateGroup>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SplitterKind {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SplitterDrag {
    pub(crate) kind: SplitterKind,
    pub(crate) start_x: f32,
    pub(crate) start_width: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ContextMenuState {
    pub(crate) node_id: u32,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) delete_armed: bool,
}

pub(crate) struct AiProgressState {
    pub(crate) title: String,
    pub(crate) detail: String,
    pub(crate) started: std::time::Instant,
}

#[derive(Clone, Debug)]
pub(crate) struct AiQuickActionItem {
    pub(crate) path: String,
    pub(crate) title: String,
    pub(crate) tier: RiskTier,
    pub(crate) side_effect: String,
    pub(crate) action: CleanupActionKind,
    pub(crate) armed: bool,
    pub(crate) deleted: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct AiNodeTarget {
    pub(crate) node_id: u32,
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) armed: bool,
    pub(crate) deleted: bool,
}

pub(crate) enum AsyncAiMsg {
    NodeAnswer(Result<AiAnalysisResult, String>),
    DiskDiagnosis(String, Result<AiAnalysisResult, String>),
    Balance(Result<RemoteBalanceResult, String>),
    ModelsFetched(Result<Vec<String>, String>),
    ElevationDone(Result<(), String>),
    SingleDeleteDone(u32, String, Result<(), String>, Vec<DriveInfo>),
    AiQuickDeleteDone {
        path: String,
        label: String,
        node_id: Option<u32>,
        result: Result<(), String>,
        drives: Vec<DriveInfo>,
    },
    BackupOpDone {
        result: Result<String, String>,
        backups: Vec<BackupManifest>,
        drives: Vec<DriveInfo>,
    },
    CleanupDone(CleanupBatchReport, Vec<DriveInfo>, Vec<BackupManifest>),
}

pub struct SpaceCleanerApp {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) active_field: ActiveField,
    pub(crate) theme_mode: ThemeMode,
    pub(crate) elevated: bool,
    pub(crate) prefer_mft: bool,
    pub(crate) elev_busy: bool,
    pub(crate) last_used_mft: bool,
    pub(crate) sidebar_width: f32,
    pub(crate) inspector_width: f32,
    pub(crate) splitter_drag: Option<SplitterDrag>,
    pub(crate) context_menu: Option<ContextMenuState>,
    pub(crate) drives: Vec<DriveInfo>,
    pub(crate) tree: Option<Arc<Tree>>,
    pub(crate) vals: Option<Arc<Values>>,
    pub(crate) vals_ver: u64,
    pub(crate) view_root: u32,
    pub(crate) history_back: Vec<u32>,
    pub(crate) expanded: Arc<HashSet<u32>>,
    pub(crate) expanded_ver: u64,
    pub(crate) hovered_node: Option<u32>,
    pub(crate) selected_node: Option<u32>,
    last_click: Option<(u32, std::time::Instant)>,
    pub(crate) filter_input: String,
    pub(crate) filter_idx: Option<usize>,
    pub(crate) include_free: bool,
    pub(crate) include_unknown: bool,
    pub(crate) detail: DetailPreset,
    pub(crate) tab: MainTab,
    pub(crate) show_inspector: bool,
    pub(crate) show_settings: bool,
    pub(crate) show_model_picker: bool,
    pub(crate) settings_feedback: Option<(bool, String)>,
    pub(crate) active_scan: Option<ActiveScan>,
    pub(crate) status_notice: Option<String>,
    pub(crate) treemap_state: Rc<RefCell<TreemapState>>,

    // Phase 2: History diff & Dupes
    pub(crate) changes: Vec<FolderChange>,
    pub(crate) prev_snapshot_time: Option<i64>,
    pub(crate) dup_min_idx: usize,
    pub(crate) active_dupes: Option<ActiveDupes>,
    pub(crate) dup_groups: Vec<DuplicateGroup>,

    // Phase 3: Persisted AI provider, DPAPI key, Quota & Responses
    pub(crate) discovered_providers: Vec<DiscoveredProvider>,
    pub(crate) active_discovered_label: Option<String>,
    pub(crate) persisted: PersistedConfig,
    pub(crate) api_key_draft: String,
    pub(crate) base_url_draft: String,
    pub(crate) model_draft: String,
    pub(crate) budget_draft: String,
    pub(crate) quota: QuotaTracker,
    pub(crate) ai_preview_tokens: Option<u64>,
    pub(crate) ai_busy: bool,
    pub(crate) ai_progress: Option<AiProgressState>,
    pub(crate) ai_last_meta: Option<String>,
    pub(crate) ai_reply_text: Option<String>,
    pub(crate) ai_blocked_redlines: usize,
    pub(crate) ai_quick_items: Vec<AiQuickActionItem>,
    pub(crate) ai_node_target: Option<AiNodeTarget>,
    pub(crate) pending_ai_diagnose_after_scan: bool,
    async_tx: Sender<AsyncAiMsg>,
    async_rx: Receiver<AsyncAiMsg>,

    // Phase 4: Safe Cleanup & Backups
    pub(crate) quick_report: Option<QuickScanReport>,
    pub(crate) cleanup_items: Vec<SelectableCleanupItem>,
    pub(crate) confirm_armed: bool,
    pub(crate) cleanup_busy: bool,
    pub(crate) running_blockers: Vec<String>,
    pub(crate) last_cleanup_report: Option<CleanupBatchReport>,
    pub(crate) backups: Vec<BackupManifest>,
}

pub(crate) const DUP_MIN_PRESETS: &[(u64, &str)] = &[
    (1 << 20, "≥ 1 MB"),
    (10 << 20, "≥ 10 MB"),
    (100 << 20, "≥ 100 MB"),
];

impl SpaceCleanerApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let drives = list_windows_drives();
        let elevated = is_elevated();
        let mut persisted = load_config();
        let mut api_key_draft = persisted.decrypt_api_key();
        let discovered_providers = discover_local_providers();
        let mut active_discovered_label = None;
        let mut auto_loaded_notice = None;
        let mut auto_fetch_balance = false;

        if api_key_draft.is_empty() {
            if let Some(first) = discovered_providers.first() {
                persisted.provider = first.config.clone();
                api_key_draft = first.api_key.clone();
                active_discovered_label = Some(first.source_label.clone());
                auto_fetch_balance = first.config.supports_remote_balance;
                auto_loaded_notice = Some(format!(
                    "已自动读取本机 AI 配置：{}（{}）",
                    first.source_label, first.config.model
                ));
            }
        }

        // Ensure available_models is always populated for the model dropdown list.
        if persisted.provider.available_models.is_empty() {
            let mut models = Vec::new();
            if !persisted.provider.model.trim().is_empty() {
                models.push(persisted.provider.model.clone());
            }
            if let Some(preset) = PROVIDER_PRESETS.get(persisted.active_preset_idx) {
                for &m in preset.models {
                    if !models.iter().any(|x| x == m) {
                        models.push(m.to_string());
                    }
                }
            }
            persisted.provider.available_models = models;
        }

        // Migrate untouched old default (50.0 with zero spend and no saved key) to 0 (unlimited).
        if persisted.encrypted_api_key.is_empty()
            && persisted.spent_total == 0.0
            && persisted.provider.budget_limit == Some(50.0)
        {
            persisted.provider.budget_limit = Some(0.0);
        }

        let base_url_draft = persisted.provider.base_url.clone();
        let model_draft = persisted.provider.model.clone();
        let budget_val = persisted.provider.budget_limit.unwrap_or(0.0).max(0.0);
        let budget_draft = format_budget_input(budget_val);

        let quota = QuotaTracker::new(
            persisted.provider.currency,
            QuotaSource::LocalBudget {
                total_budget: budget_val,
                spent_total: persisted.spent_total,
            },
        );
        let running_blockers = detect_running_blockers();
        let backups = list_backups();
        let (async_tx, async_rx) = mpsc::channel();

        let mut app = Self {
            focus_handle,
            active_field: ActiveField::None,
            theme_mode: ThemeMode::Light,
            elevated,
            prefer_mft: true,
            elev_busy: false,
            last_used_mft: false,
            sidebar_width: 230.0,
            inspector_width: 316.0,
            splitter_drag: None,
            context_menu: None,
            drives,
            tree: None,
            vals: None,
            vals_ver: 0,
            view_root: 0,
            history_back: Vec::new(),
            expanded: Arc::new(HashSet::new()),
            expanded_ver: 0,
            hovered_node: None,
            selected_node: None,
            last_click: None,
            filter_input: String::new(),
            filter_idx: None,
            include_free: true,
            include_unknown: true,
            detail: DetailPreset::Balanced,
            tab: MainTab::Treemap,
            show_inspector: true,
            show_settings: false,
            show_model_picker: false,
            settings_feedback: None,
            active_scan: None,
            status_notice: auto_loaded_notice.or_else(|| {
                if elevated {
                    Some("当前为管理员模式：点击左侧磁盘即可启用 NTFS MFT 极速扫描".into())
                } else {
                    Some("选择左侧磁盘或快捷目录开始扫描".into())
                }
            }),
            treemap_state: Rc::new(RefCell::new(TreemapState::default())),
            changes: Vec::new(),
            prev_snapshot_time: None,
            dup_min_idx: 1,
            active_dupes: None,
            dup_groups: Vec::new(),
            discovered_providers,
            active_discovered_label,
            persisted,
            api_key_draft,
            base_url_draft,
            model_draft,
            budget_draft,
            quota,
            ai_preview_tokens: None,
            ai_busy: false,
            ai_progress: None,
            ai_last_meta: None,
            ai_reply_text: None,
            ai_blocked_redlines: 0,
            ai_quick_items: Vec::new(),
            ai_node_target: None,
            pending_ai_diagnose_after_scan: false,
            async_tx,
            async_rx,
            quick_report: None,
            cleanup_items: Vec::new(),
            confirm_armed: false,
            cleanup_busy: false,
            running_blockers,
            last_cleanup_report: None,
            backups,
        };

        if auto_fetch_balance {
            app.trigger_balance_refresh();
        }

        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;
            let keep = this.update(cx, |app, cx| {
                if app.poll_background_tasks(cx) {
                    cx.notify();
                }
            });
            if keep.is_err() {
                break;
            }
        })
        .detach();

        // Default to scanning C:\ immediately on startup (both normal and elevated modes).
        let default_target = if PathBuf::from(r"C:\").exists() {
            PathBuf::from(r"C:\")
        } else if let Some(first) = app.drives.first() {
            first.root.clone()
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        };
        app.start_scan(default_target);
        app
    }

    fn set_notice(&mut self, msg: impl Into<String>) {
        self.hovered_node = None;
        self.status_notice = Some(msg.into());
    }

    fn set_settings_notice(&mut self, is_err: bool, msg: impl Into<String>) {
        let s = msg.into();
        self.hovered_node = None;
        self.settings_feedback = Some((is_err, s.clone()));
        self.status_notice = Some(s);
    }

    fn poll_background_tasks(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;

        if let Some(scan) = &self.active_scan {
            match scan.rx.try_recv() {
                Ok(result) => {
                    let target = scan.target.clone();
                    self.active_scan = None;
                    self.last_used_mft = result.used_mft;
                    if let Some(err) = result.error {
                        self.pending_ai_diagnose_after_scan = false;
                        self.set_notice(err);
                    } else if let Some(raw) = result.root {
                        let tree = Arc::new(Tree::from_scan(raw, target.clone()));
                        self.view_root = tree.root;
                        self.history_back.clear();
                        self.expanded = Arc::new(HashSet::new());
                        self.expanded_ver += 1;
                        self.hovered_node = None;
                        self.selected_node = Some(tree.root);
                        self.dup_groups.clear();
                        self.tree = Some(tree);
                        self.recompute_values();
                        if !result.cancelled {
                            self.update_history_snapshots(&target);
                        }
                        let mode_tag = if result.used_mft { "NTFS MFT" } else { "并行遍历" };
                        if result.cancelled {
                            self.pending_ai_diagnose_after_scan = false;
                            self.set_notice(format!("已中止扫描（耗时 {} ms）", result.elapsed_ms));
                        } else {
                            self.set_notice(format!(
                                "扫描完成（{mode_tag}）：{}（耗时 {:.2}s）",
                                target.display(),
                                result.elapsed_ms as f64 / 1000.0
                            ));
                            if self.pending_ai_diagnose_after_scan {
                                self.pending_ai_diagnose_after_scan = false;
                                self.trigger_ai_disk_diagnosis();
                            }
                        }
                    }
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    changed = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active_scan = None;
                    self.set_notice("扫描线程意外退出");
                    changed = true;
                }
            }
        }

        if let Some(dupes) = &self.active_dupes {
            match dupes.rx.try_recv() {
                Ok(groups) => {
                    self.active_dupes = None;
                    let total_wasted: u64 = groups.iter().map(|g| g.wasted_bytes()).sum();
                    self.set_notice(format!(
                        "查重完成：发现 {} 组重复文件，可节省约 {}",
                        groups.len(),
                        format_bytes(total_wasted)
                    ));
                    self.dup_groups = groups;
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    changed = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active_dupes = None;
                    changed = true;
                }
            }
        }

        while let Ok(msg) = self.async_rx.try_recv() {
            self.handle_async_ai_msg(msg, cx);
            changed = true;
        }
        if self.ai_progress.is_some() {
            changed = true;
        }

        changed
    }

    fn update_history_snapshots(&mut self, target: &PathBuf) {
        let Some(tree) = &self.tree else { return };
        let unfiltered = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let prev_list = list_snapshots(target);
        if let Some(prev_entry) = prev_list.first() {
            if let Ok(prev_snap) = load_snapshot(&prev_entry.file) {
                self.changes = compute_changes(tree, &unfiltered, &prev_snap);
                self.prev_snapshot_time = Some(prev_snap.time);
            }
        } else {
            self.changes.clear();
            self.prev_snapshot_time = None;
        }
        let now_snap = capture_snapshot(tree, &unfiltered, now_unix_secs(), self.elevated);
        let _ = save_snapshot(target, &now_snap);
        self.refresh_ai_preview_estimate();
    }

    fn handle_async_ai_msg(&mut self, msg: AsyncAiMsg, cx: &mut Context<Self>) {
        match msg {
            AsyncAiMsg::NodeAnswer(res) => {
                self.ai_busy = false;
                let elapsed = self
                    .ai_progress
                    .take()
                    .map(|p| p.started.elapsed().as_secs_f32())
                    .unwrap_or(0.0);
                match res {
                    Ok(ans) => {
                        let tok = ans.usage.total_tokens();
                        self.record_usage("点选研判", ans.usage);
                        self.ai_last_meta = Some(format!(
                            "单项研判完成 · {:.1}s · {}",
                            elapsed,
                            format_tokens(tok)
                        ));
                        self.ai_reply_text = Some(ans.summary_markdown);
                        self.set_notice("AI 单项研判已完成");
                    }
                    Err(e) => {
                        self.ai_last_meta = Some(format!("请求失败 · {:.1}s", elapsed));
                        self.ai_reply_text = Some(format!("### 请求失败\n\n> {e}"));
                        self.set_notice(format!("AI 请求失败：{e}"));
                    }
                }
            }
            AsyncAiMsg::DiskDiagnosis(scope_label, res) => {
                self.ai_busy = false;
                let elapsed = self
                    .ai_progress
                    .take()
                    .map(|p| p.started.elapsed().as_secs_f32())
                    .unwrap_or(0.0);
                match res {
                    Ok(ans) => {
                        let tok = ans.usage.total_tokens();
                        let added_count = ans.suggestions.len();
                        self.record_usage("定向诊断", ans.usage);
                        self.ai_blocked_redlines = ans.blocked_redline_count;
                        self.ai_last_meta = Some(format!(
                            "{scope_label} · {:.1}s · {} · {} 条建议",
                            elapsed,
                            format_tokens(tok),
                            added_count
                        ));
                        self.ai_reply_text = Some(ans.summary_markdown);
                        self.ai_quick_items.clear();
                        for s in ans.suggestions {
                            let action = match s.action.as_str() {
                                "recycle" => CleanupActionKind::RecycleBin,
                                "pip_purge" => {
                                    CleanupActionKind::Official(OfficialCmd::PipCachePurge)
                                }
                                "npm_clean" => {
                                    CleanupActionKind::Official(OfficialCmd::NpmCacheClean)
                                }
                                "dism_cleanup" => {
                                    CleanupActionKind::Official(OfficialCmd::DismComponentCleanup)
                                }
                                _ => CleanupActionKind::BackupAndClean,
                            };
                            let side_desc = format!("{} · {}", s.reason, s.side_effect);
                            self.ai_quick_items.push(AiQuickActionItem {
                                path: s.path.clone(),
                                title: s.title.clone(),
                                tier: s.tier,
                                side_effect: side_desc.clone(),
                                action,
                                armed: false,
                                deleted: false,
                            });
                            let exists = self
                                .cleanup_items
                                .iter()
                                .any(|c| c.path.eq_ignore_ascii_case(&s.path));
                            if !exists {
                                self.cleanup_items.push(SelectableCleanupItem {
                                    path: s.path,
                                    bytes: 0,
                                    tier: s.tier,
                                    title: s.title,
                                    side_effect: side_desc,
                                    source: "AI 建议",
                                    action,
                                    selected: false,
                                });
                            }
                        }
                        self.set_notice(format!(
                            "AI 诊断完成（{scope_label}）：提取 {} 条可执行建议，红线拦截 {} 条",
                            added_count, ans.blocked_redline_count
                        ));
                    }
                    Err(e) => {
                        self.ai_last_meta = Some(format!("诊断失败 · {:.1}s", elapsed));
                        self.ai_reply_text = Some(format!("### 诊断失败（{scope_label}）\n\n> {e}"));
                        self.set_notice(format!("AI 诊断失败：{e}"));
                    }
                }
            }
            AsyncAiMsg::Balance(res) => {
                self.ai_busy = false;
                match res {
                    Ok(bal) => {
                        self.quota
                            .update_remote_balance(bal.remaining, bal.total, now_unix_secs());
                        self.set_settings_notice(
                            false,
                            format!("{}：{:.2}", bal.note, bal.remaining),
                        );
                    }
                    Err(e) => {
                        self.set_settings_notice(true, e);
                    }
                }
            }
            AsyncAiMsg::ModelsFetched(res) => {
                self.ai_busy = false;
                match res {
                    Ok(models) => {
                        let count = models.len();
                        self.persisted.provider.available_models = models;
                        if !self
                            .persisted
                            .provider
                            .available_models
                            .iter()
                            .any(|m| m == &self.model_draft)
                        {
                            if let Some(first) = self.persisted.provider.available_models.first() {
                                self.model_draft = first.clone();
                                self.persisted.provider.model = first.clone();
                            }
                        }
                        self.show_model_picker = true;
                        let _ = save_config(&self.persisted);
                        self.set_settings_notice(false, format!("已拉取 {count} 个可用模型，请在下方列表选择"));
                    }
                    Err(e) => {
                        self.set_settings_notice(true, e);
                    }
                }
            }
            AsyncAiMsg::ElevationDone(res) => {
                self.elev_busy = false;
                match res {
                    Ok(()) => {
                        // Seamlessly close the old non-elevated instance once the elevated app launches.
                        cx.quit();
                    }
                    Err(e) => {
                        self.set_notice(e);
                    }
                }
            }
            AsyncAiMsg::SingleDeleteDone(node_id, label, res, drives) => match res {
                Ok(()) => {
                    if let Some(tree_arc) = self.tree.as_mut() {
                        let tree = Arc::make_mut(tree_arc);
                        if (node_id as usize) < tree.nodes.len() {
                            tree.zero_out_subtree(node_id);
                        }
                    }
                    self.recompute_values();
                    self.drives = drives;
                    self.set_notice(format!("已安全移入回收站：{label}"));
                }
                Err(e) => {
                    self.set_notice(format!("删除失败（{label}）：{e}"));
                }
            },
            AsyncAiMsg::AiQuickDeleteDone {
                path,
                label,
                node_id,
                result,
                drives,
            } => match result {
                Ok(()) => {
                    for item in &mut self.ai_quick_items {
                        if item.path.eq_ignore_ascii_case(&path) {
                            item.armed = false;
                            item.deleted = true;
                        }
                    }
                    if let Some(target) = self.ai_node_target.as_mut() {
                        if target.path.to_string_lossy().eq_ignore_ascii_case(&path) {
                            target.armed = false;
                            target.deleted = true;
                        }
                    }
                    self.cleanup_items
                        .retain(|c| !c.path.eq_ignore_ascii_case(&path));

                    if let Some(tree_arc) = self.tree.as_mut() {
                        let resolved = node_id
                            .or_else(|| tree_arc.find_node_by_path(std::path::Path::new(&path)));
                        if let Some(id) = resolved {
                            let tree = Arc::make_mut(tree_arc);
                            if (id as usize) < tree.nodes.len() {
                                tree.zero_out_subtree(id);
                            }
                        }
                    }
                    self.recompute_values();
                    self.drives = drives;
                    self.set_notice(format!("已从 AI 分析快捷移入回收站：{label}"));
                }
                Err(e) => {
                    for item in &mut self.ai_quick_items {
                        if item.path.eq_ignore_ascii_case(&path) {
                            item.armed = false;
                        }
                    }
                    if let Some(target) = self.ai_node_target.as_mut() {
                        if target.path.to_string_lossy().eq_ignore_ascii_case(&path) {
                            target.armed = false;
                        }
                    }
                    self.set_notice(format!("快捷删除失败（{label}）：{e}"));
                }
            },
            AsyncAiMsg::BackupOpDone {
                result,
                backups,
                drives,
            } => {
                self.cleanup_busy = false;
                self.backups = backups;
                self.drives = drives;
                match result {
                    Ok(msg) => self.set_notice(msg),
                    Err(e) => self.set_notice(e),
                }
            }
            AsyncAiMsg::CleanupDone(report, drives, backups) => {
                self.cleanup_busy = false;
                self.confirm_armed = false;
                self.drives = drives;
                self.backups = backups;
                self.running_blockers = report.running_blockers.clone();
                let ok_n = report.outcomes.iter().filter(|o| o.ok).count();
                self.set_notice(format!(
                    "清理完成：成功 {}/{} 项，实测释放 {}",
                    ok_n,
                    report.outcomes.len(),
                    format_bytes(report.total_freed_bytes)
                ));
                self.last_cleanup_report = Some(report);
            }
        }
    }

    fn record_usage(&mut self, label: &str, usage: space_ai::quota::TokenUsage) {
        let cost = self.quota.record_request(
            self.persisted.provider.id.clone(),
            self.persisted.provider.model.clone(),
            label,
            usage,
            &self.persisted.provider.pricing,
            now_unix_secs(),
        );
        self.persisted.spent_total += cost;
        if let Some(last) = self.quota.records().last() {
            self.persisted.recent_records.push(last.clone());
            self.persisted.trim_records();
        }
        let _ = save_config(&self.persisted);
    }

    pub(crate) fn start_scan(&mut self, target: PathBuf) {
        if let Some(prev) = self.active_scan.take() {
            prev.progress.cancel.store(true, Relaxed);
        }
        let progress = Arc::new(ScanProgress::default());
        let p_clone = progress.clone();
        let path_clone = target.clone();
        let prefer_mft = self.prefer_mft;
        let (tx, rx) = mpsc::channel();
        let spawn_res = std::thread::Builder::new()
            .name("spacecleaner-scan".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let res = scan_path_with_options(&path_clone, prefer_mft, p_clone);
                let _ = tx.send(res);
            });
        if let Err(e) = spawn_res {
            self.set_notice(format!("启动扫描线程失败：{e}"));
            return;
        }
        self.active_scan = Some(ActiveScan {
            target: target.clone(),
            progress,
            rx,
        });
        self.set_notice(format!("正在扫描 {} ...", target.display()));
    }

    pub(crate) fn cancel_scan(&mut self) {
        if let Some(scan) = &self.active_scan {
            scan.progress.cancel.store(true, Relaxed);
            self.set_notice("正在取消扫描...");
        }
    }

    pub(crate) fn toggle_mft_mode(&mut self) {
        self.prefer_mft = !self.prefer_mft;
        let label = if self.prefer_mft {
            "已切换为 MFT 极速扫描模式（重新扫描整盘生效）"
        } else {
            "已切换为标准并行遍历模式（重新扫描生效）"
        };
        self.set_notice(label);
        if let Some(tree) = &self.tree {
            let root = tree.root_path.clone();
            self.start_scan(root);
        }
    }

    pub(crate) fn open_context_menu(&mut self, node_id: u32, pos_x: f32, pos_y: f32) {
        let Some(tree) = &self.tree else { return };
        if (node_id as usize) >= tree.nodes.len() || tree.nodes[node_id as usize].is_pseudo() {
            return;
        }
        self.selected_node = Some(node_id);
        self.context_menu = Some(ContextMenuState {
            node_id,
            x: pos_x.max(8.0),
            y: pos_y.max(8.0),
            delete_armed: false,
        });
    }

    pub(crate) fn close_context_menu(&mut self) {
        self.context_menu = None;
    }

    pub(crate) fn ctx_open_folder(&mut self, node_id: u32) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id);
            let _ = open_in_explorer(&p);
        }
    }

    pub(crate) fn ctx_open_file(&mut self, node_id: u32) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id);
            if let Err(e) = open_file_default(&p) {
                self.set_notice(format!("打开文件失败：{e}"));
            }
        }
    }

    pub(crate) fn ctx_show_properties(&mut self, node_id: u32) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id);
            if let Err(e) = show_file_properties(&p) {
                self.set_notice(format!("打开属性窗口失败：{e}"));
            }
        }
    }

    pub(crate) fn ctx_copy_path(&mut self, node_id: u32, cx: &mut Context<Self>) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id).to_string_lossy().into_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(p.clone()));
            self.set_notice(format!("已复制路径：{p}"));
        }
    }

    pub(crate) fn ctx_safe_delete(&mut self, node_id: u32) {
        let armed = self.context_menu.map(|m| m.delete_armed).unwrap_or(false);
        if !armed {
            if let Some(m) = self.context_menu.as_mut() {
                m.delete_armed = true;
            }
            return;
        }
        self.context_menu = None;
        let Some(tree) = &self.tree else { return };
        let path = tree.path_of(node_id);
        let label = tree.nodes[node_id as usize].name.to_string();
        let tx = self.async_tx.clone();
        self.set_notice(format!("正在将 {label} 安全移入回收站..."));
        std::thread::spawn(move || {
            let res = safe_recycle_path(&path).map_err(|e| e.to_string());
            let drives = list_windows_drives();
            let _ = tx.send(AsyncAiMsg::SingleDeleteDone(node_id, label, res, drives));
        });
    }

    pub(crate) fn start_splitter_drag(&mut self, kind: SplitterKind, ev: &MouseDownEvent) {
        let start_width = match kind {
            SplitterKind::Left => self.sidebar_width,
            SplitterKind::Right => self.inspector_width,
        };
        self.context_menu = None;
        self.hovered_node = None;
        self.splitter_drag = Some(SplitterDrag {
            kind,
            start_x: f32::from(ev.position.x),
            start_width,
        });
    }

    fn handle_root_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = self.splitter_drag {
            let dx = f32::from(ev.position.x) - drag.start_x;
            match drag.kind {
                SplitterKind::Left => {
                    self.sidebar_width = (drag.start_width + dx).clamp(160.0, 420.0);
                }
                SplitterKind::Right => {
                    self.inspector_width = (drag.start_width - dx).clamp(250.0, 560.0);
                }
            }
            cx.notify();
        }
    }

    fn handle_root_mouse_up(
        &mut self,
        _ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.splitter_drag.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn trigger_uac_relaunch(&mut self) {
        if self.elev_busy || self.elevated {
            return;
        }
        let cwd = std::env::current_dir().ok();
        let tx = self.async_tx.clone();
        self.elev_busy = true;
        self.set_notice("正在后台请求 UAC 管理员授权（请留意系统弹窗）...");
        std::thread::spawn(move || {
            let res = relaunch_as_admin(cwd.as_deref()).map_err(|e| e.to_string());
            let _ = tx.send(AsyncAiMsg::ElevationDone(res));
        });
    }

    pub(crate) fn start_dupes_scan(&mut self) {
        let Some(tree) = &self.tree else { return };
        if let Some(prev) = self.active_dupes.take() {
            prev.progress.cancel.store(true, Relaxed);
        }
        let min_bytes = DUP_MIN_PRESETS[self.dup_min_idx].0;
        let cands = collect_candidates(tree, self.view_root, min_bytes);
        let progress = Arc::new(DupProgress::default());
        let p2 = progress.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let groups = find_duplicates(cands, p2);
            let _ = tx.send(groups);
        });
        self.active_dupes = Some(ActiveDupes { progress, rx });
        self.set_notice("正在执行三阶段 xxh3 重复文件扫描...");
    }

    pub(crate) fn recompute_values(&mut self) {
        let Some(tree) = &self.tree else { return };
        let active_query = if !self.filter_input.trim().is_empty() {
            self.filter_input.as_str()
        } else if let Some(i) = self.filter_idx {
            PRESET_FILTERS[i].query
        } else {
            ""
        };
        let filter = if active_query.is_empty() {
            Filter::default()
        } else {
            Filter::parse(active_query, now_unix_secs())
        };
        let vals = Arc::new(tree.compute_values(
            SizeMode::OnDisk,
            &filter,
            self.include_free,
            self.include_unknown,
        ));
        let report = quick_scan_tree(tree, &vals, 10 * 1024 * 1024);
        self.rebuild_cleanup_items_from_rules(&report);
        self.quick_report = Some(report);
        self.vals = Some(vals);
        self.vals_ver = self.vals_ver.wrapping_add(1);
        self.refresh_ai_preview_estimate();
    }

    fn rebuild_cleanup_items_from_rules(&mut self, report: &QuickScanReport) {
        let mut items = Vec::new();
        for c in report
            .tier0
            .iter()
            .chain(report.tier1.iter())
            .chain(report.tier2.iter())
        {
            let action = match c.tier {
                RiskTier::Tier0Safe => CleanupActionKind::RecycleBin,
                _ => CleanupActionKind::BackupAndClean,
            };
            items.push(SelectableCleanupItem {
                path: c.path.clone(),
                bytes: c.bytes,
                tier: c.tier,
                title: c.title.clone(),
                side_effect: c.side_effect.clone(),
                source: "本地规则",
                action,
                selected: false,
            });
        }
        self.cleanup_items = items;
        self.confirm_armed = false;
    }

    pub(crate) fn refresh_ai_preview_estimate(&mut self) {
        if let (Some(tree), Some(vals)) = (&self.tree, &self.vals) {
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

    pub(crate) fn navigate_to(&mut self, target: u32) {
        let Some(tree) = &self.tree else { return };
        if !tree.nodes[target as usize].is_dir() || target == self.view_root {
            return;
        }
        self.history_back.push(self.view_root);
        self.view_root = target;
        self.selected_node = Some(target);
        self.hovered_node = None;
        self.expanded = Arc::new(HashSet::new());
        self.expanded_ver += 1;
        self.refresh_ai_preview_estimate();
    }

    pub(crate) fn navigate_up(&mut self) {
        let Some(tree) = &self.tree else { return };
        let parent = tree.nodes[self.view_root as usize].parent;
        if parent != space_core::model::NONE {
            self.navigate_to(parent);
        }
    }

    pub(crate) fn navigate_back(&mut self) {
        if let Some(prev) = self.history_back.pop() {
            self.view_root = prev;
            self.selected_node = Some(prev);
            self.hovered_node = None;
            self.expanded = Arc::new(HashSet::new());
            self.expanded_ver += 1;
            self.refresh_ai_preview_estimate();
        }
    }

    pub(crate) fn apply_discovered_provider(&mut self, idx: usize) {
        let Some(item) = self.discovered_providers.get(idx).cloned() else {
            return;
        };
        self.persisted.provider = item.config.clone();
        self.api_key_draft = item.api_key;
        self.base_url_draft = item.config.base_url;
        self.model_draft = item.config.model.clone();
        let budget = item.config.budget_limit.unwrap_or(0.0).max(0.0);
        self.budget_draft = format_budget_input(budget);
        self.active_discovered_label = Some(item.source_label.clone());
        self.show_model_picker = false;
        self.quota = QuotaTracker::new(
            item.config.currency,
            QuotaSource::LocalBudget {
                total_budget: budget,
                spent_total: self.persisted.spent_total,
            },
        );
        self.save_provider_settings();
        self.set_settings_notice(
            false,
            format!(
                "已切换本机配置：{}（模型：{}，可选 {} 个模型）",
                item.source_label,
                item.config.model,
                item.config.available_models.len()
            ),
        );
        if item.config.supports_remote_balance {
            self.trigger_balance_refresh();
        }
    }

    pub(crate) fn refresh_discovered_providers(&mut self) {
        self.discovered_providers = discover_local_providers();
        if self.discovered_providers.is_empty() {
            self.set_settings_notice(
                false,
                "重扫完成：未在 Powertools / Claude Code / Codex / OpenCode / 环境变量中检测到带 Key 的配置",
            );
        } else {
            let names: Vec<String> = self
                .discovered_providers
                .iter()
                .map(|d| d.source_label.clone())
                .collect();
            self.set_settings_notice(
                false,
                format!(
                    "重扫完成：发现 {} 个本机配置（{}）",
                    names.len(),
                    names.join("、")
                ),
            );
        }
    }

    pub(crate) fn select_provider_preset(&mut self, idx: usize) {
        if idx >= PROVIDER_PRESETS.len() {
            return;
        }
        self.active_discovered_label = None;
        self.show_model_picker = false;
        let preset = &PROVIDER_PRESETS[idx];
        self.persisted.active_preset_idx = idx;
        self.persisted.provider = ProviderConfig::from_preset(preset);
        self.base_url_draft = self.persisted.provider.base_url.clone();
        self.model_draft = self.persisted.provider.model.clone();
        self.budget_draft = "0".to_string();
        self.quota = QuotaTracker::new(
            self.persisted.provider.currency,
            QuotaSource::LocalBudget {
                total_budget: 0.0,
                spent_total: self.persisted.spent_total,
            },
        );
        self.set_settings_notice(
            false,
            format!("已切换供应商预设：{}（预算默认 0 = 无限）", preset.name),
        );
    }

    pub(crate) fn select_reasoning_effort(&mut self, effort: ReasoningEffort) {
        self.persisted.provider.reasoning_effort = effort;
        let _ = save_config(&self.persisted);
        self.set_settings_notice(false, format!("已切换思考强度：{}", effort.label()));
    }

    pub(crate) fn select_model(&mut self, model: String) {
        self.model_draft = model.clone();
        self.persisted.provider.model = model.clone();
        self.show_model_picker = false;
        if !self
            .persisted
            .provider
            .available_models
            .iter()
            .any(|m| m == &model)
        {
            self.persisted.provider.available_models.insert(0, model.clone());
        }
        let _ = save_config(&self.persisted);
        self.set_settings_notice(false, format!("已选择模型：{model}"));
    }

    pub(crate) fn save_provider_settings(&mut self) {
        self.persisted.provider.base_url = self.base_url_draft.trim().to_string();
        self.persisted.provider.model = self.model_draft.trim().to_string();
        if !self.persisted.provider.model.is_empty()
            && !self
                .persisted
                .provider
                .available_models
                .iter()
                .any(|m| m == &self.persisted.provider.model)
        {
            self.persisted
                .provider
                .available_models
                .insert(0, self.persisted.provider.model.clone());
        }
        let parsed_budget = if self.budget_draft.trim().is_empty() {
            0.0
        } else {
            self.budget_draft.trim().parse::<f64>().unwrap_or(0.0).max(0.0)
        };
        self.budget_draft = format_budget_input(parsed_budget);
        self.persisted.provider.budget_limit = Some(parsed_budget);
        self.quota
            .set_local_budget(parsed_budget, self.persisted.spent_total);

        if let Err(e) = self.persisted.set_api_key_plaintext(&self.api_key_draft) {
            self.set_settings_notice(true, format!("DPAPI 加密保存 API Key 失败：{e}"));
            return;
        }
        match save_config(&self.persisted) {
            Ok(()) => {
                let b_desc = if parsed_budget <= 0.0 {
                    "无限".to_string()
                } else {
                    format!("{parsed_budget:.2}")
                };
                self.active_field = ActiveField::None;
                self.set_settings_notice(
                    false,
                    format!(
                        "已通过 DPAPI 加密保存（模型：{} · 预算：{b_desc}）",
                        self.persisted.provider.model
                    ),
                );
            }
            Err(e) => {
                self.set_settings_notice(true, format!("写入配置文件失败：{e}"));
            }
        }
    }

    pub(crate) fn trigger_fetch_models(&mut self) {
        if self.ai_busy {
            self.set_settings_notice(false, "已有 AI 请求进行中，请稍候...");
            return;
        }
        self.persisted.provider.base_url = self.base_url_draft.trim().to_string();
        let provider = self.persisted.provider.clone();
        let key = self.api_key_draft.clone();
        let tx = self.async_tx.clone();
        self.ai_busy = true;
        self.set_settings_notice(false, "正在从 API 拉取可用模型列表 (GET /models)...");
        std::thread::spawn(move || {
            let res = fetch_remote_models(&provider, &key).map_err(|e| e.to_string());
            let _ = tx.send(AsyncAiMsg::ModelsFetched(res));
        });
    }

    pub(crate) fn trigger_balance_refresh(&mut self) {
        if self.ai_busy {
            self.set_settings_notice(false, "已有 AI 请求进行中，请稍候...");
            return;
        }
        self.persisted.provider.base_url = self.base_url_draft.trim().to_string();
        let provider = self.persisted.provider.clone();
        let key = self.api_key_draft.clone();
        let tx = self.async_tx.clone();
        self.ai_busy = true;
        self.set_settings_notice(false, "正在查询供应商实时余额...");
        std::thread::spawn(move || {
            let res = query_remote_balance(&provider, &key).map_err(|e| e.to_string());
            let _ = tx.send(AsyncAiMsg::Balance(res));
        });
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

    pub(crate) fn diagnose_drive(&mut self, root: PathBuf) {
        if self.ai_busy {
            self.set_notice("已有 AI 分析正在进行，请稍候...");
            return;
        }
        self.show_inspector = true;
        let same_loaded = self.active_scan.is_none()
            && self.tree.as_ref().is_some_and(|t| {
                t.root_path
                    .to_string_lossy()
                    .trim_end_matches(['\\', '/'])
                    .eq_ignore_ascii_case(root.to_string_lossy().trim_end_matches(['\\', '/']))
            });
        if same_loaded {
            if let Some(tree) = &self.tree {
                let r = tree.root;
                if self.view_root != r {
                    self.view_root = r;
                    self.selected_node = Some(r);
                    self.refresh_ai_preview_estimate();
                }
            }
            self.trigger_ai_disk_diagnosis();
        } else {
            self.pending_ai_diagnose_after_scan = true;
            self.start_scan(root.clone());
            self.set_notice(format!(
                "正在扫描 {}，完成后自动启动 AI 定向诊断...",
                root.display()
            ));
        }
    }

    pub(crate) fn trigger_ai_disk_diagnosis(&mut self) {
        self.trigger_ai_diagnosis_for_node(self.view_root);
    }

    pub(crate) fn trigger_ai_whole_drive_diagnosis(&mut self) {
        if let Some(tree) = &self.tree {
            let r = tree.root;
            self.trigger_ai_diagnosis_for_node(r);
        } else {
            self.set_notice("请先完成磁盘扫描");
        }
    }

    fn trigger_ai_diagnosis_for_node(&mut self, target_root: u32) {
        if self.ai_busy {
            return;
        }
        let (Some(tree), Some(vals)) = (&self.tree, &self.vals) else {
            self.set_notice("请先完成磁盘扫描");
            return;
        };
        let scope_path = tree.path_of(target_root).to_string_lossy().into_owned();
        let summary = build_ai_summary(
            tree,
            vals,
            target_root,
            10 * 1024 * 1024,
            25,
            25,
            self.changes.clone(),
        );
        let provider = self.persisted.provider.clone();
        let key = self.api_key_draft.clone();
        let est_tok = summary.estimated_prompt_tokens();
        let tx = self.async_tx.clone();
        let scope_for_msg = scope_path.clone();
        self.ai_busy = true;
        self.show_inspector = true;
        self.ai_node_target = None;
        self.ai_quick_items.clear();
        self.ai_progress = Some(AiProgressState {
            title: format!("正在定向诊断 {scope_path}"),
            detail: format!(
                "已打包摘要（约 {} tok）→ {} · {}（思考：{}）",
                est_tok,
                provider.name,
                provider.model,
                provider.reasoning_effort.label()
            ),
            started: std::time::Instant::now(),
        });
        self.set_notice(format!("正在调用 AI 定向诊断 {scope_path} ..."));
        std::thread::spawn(move || {
            let res = diagnose_disk(&provider, &key, &summary).map_err(|e| e.to_string());
            let _ = tx.send(AsyncAiMsg::DiskDiagnosis(scope_for_msg, res));
        });
    }

    pub(crate) fn trigger_ai_ask_selected(&mut self) {
        if self.ai_busy {
            return;
        }
        let (Some(tree), Some(vals), Some(id)) = (&self.tree, &self.vals, self.selected_node)
        else {
            self.set_notice("请先在分布图中选中一个文件或目录");
            return;
        };
        if tree.nodes[id as usize].is_pseudo() {
            return;
        }
        let ctx = build_node_question_context(tree, vals, id);
        let target_name = tree.nodes[id as usize].name.to_string();
        let target_path = tree.path_of(id);
        let provider = self.persisted.provider.clone();
        let key = self.api_key_draft.clone();
        let tx = self.async_tx.clone();
        self.ai_busy = true;
        self.show_inspector = true;
        self.ai_quick_items.clear();
        self.ai_node_target = Some(AiNodeTarget {
            node_id: id,
            path: target_path,
            name: target_name.clone(),
            armed: false,
            deleted: false,
        });
        self.ai_progress = Some(AiProgressState {
            title: format!("正在研判「{target_name}」"),
            detail: format!(
                "分析用途与清理风险 → {} · {}（思考：{}）",
                provider.name,
                provider.model,
                provider.reasoning_effort.label()
            ),
            started: std::time::Instant::now(),
        });
        self.set_notice("正在询问 AI 该项用途与清理风险...");
        std::thread::spawn(move || {
            let res = ask_about_node(&provider, &key, &ctx).map_err(|e| e.to_string());
            let _ = tx.send(AsyncAiMsg::NodeAnswer(res));
        });
    }

    pub(crate) fn ai_quick_action_suggestion(&mut self, idx: usize) {
        let Some(item) = self.ai_quick_items.get(idx).cloned() else {
            return;
        };
        if item.deleted {
            return;
        }
        if !item.armed {
            for (i, it) in self.ai_quick_items.iter_mut().enumerate() {
                it.armed = i == idx;
            }
            self.set_notice(format!("再次点击确认执行清理：{}", item.title));
            return;
        }
        if let Some(it) = self.ai_quick_items.get_mut(idx) {
            it.armed = false;
        }
        if let CleanupActionKind::Official(cmd) = item.action {
            if let Some(it) = self.ai_quick_items.get_mut(idx) {
                it.deleted = true;
            }
            self.run_single_official_cmd(cmd);
            return;
        }
        let path_buf = PathBuf::from(&item.path);
        if let Some(reason) = check_hard_redline(&path_buf) {
            self.set_notice(format!("红线保护已强制拦截：{}（{reason}）", item.path));
            return;
        }
        let tx = self.async_tx.clone();
        let path_str = item.path.clone();
        let label = item.title.clone();
        self.set_notice(format!("正在安全移入回收站：{label} ..."));
        std::thread::spawn(move || {
            let result = safe_recycle_path(&path_buf).map_err(|e| e.to_string());
            let drives = list_windows_drives();
            let _ = tx.send(AsyncAiMsg::AiQuickDeleteDone {
                path: path_str,
                label,
                node_id: None,
                result,
                drives,
            });
        });
    }

    pub(crate) fn ai_quick_delete_node_target(&mut self) {
        let Some(target) = self.ai_node_target.as_mut() else {
            return;
        };
        if target.deleted {
            return;
        }
        if let Some(reason) = check_hard_redline(&target.path) {
            self.set_notice(format!("红线保护不可删（{reason}）"));
            return;
        }
        if !target.armed {
            target.armed = true;
            let name = target.name.clone();
            self.set_notice(format!("再次点击确认将「{name}」移入回收站"));
            return;
        }
        target.armed = false;
        let path_buf = target.path.clone();
        let path_str = target.path.to_string_lossy().into_owned();
        let label = target.name.clone();
        let node_id = Some(target.node_id);
        let tx = self.async_tx.clone();
        self.set_notice(format!("正在安全移入回收站：{label} ..."));
        std::thread::spawn(move || {
            let result = safe_recycle_path(&path_buf).map_err(|e| e.to_string());
            let drives = list_windows_drives();
            let _ = tx.send(AsyncAiMsg::AiQuickDeleteDone {
                path: path_str,
                label,
                node_id,
                result,
                drives,
            });
        });
    }

    pub(crate) fn execute_selected_cleanup(&mut self) {
        if self.cleanup_busy {
            return;
        }
        let jobs: Vec<CleanupJobItem> = self
            .cleanup_items
            .iter()
            .filter(|i| i.selected)
            .map(|i| CleanupJobItem {
                path: PathBuf::from(&i.path),
                title: i.title.clone(),
                estimated_bytes: i.bytes,
                action: i.action,
            })
            .collect();
        if jobs.is_empty() {
            self.set_notice("请先勾选至少一条待清理项");
            return;
        }
        if !self.confirm_armed {
            self.confirm_armed = true;
            self.set_notice(format!(
                "请再次点击“确认执行清理”以清理已勾选的 {} 项（将遵守红线与备份策略）",
                jobs.len()
            ));
            return;
        }

        let tx = self.async_tx.clone();
        self.cleanup_busy = true;
        self.set_notice("正在执行安全清理并计量真实释放空间...");
        std::thread::spawn(move || {
            let report = execute_cleanup_batch(&jobs);
            let drives = list_windows_drives();
            let backups = list_backups();
            let _ = tx.send(AsyncAiMsg::CleanupDone(report, drives, backups));
        });
    }

    pub(crate) fn run_single_official_cmd(&mut self, cmd: OfficialCmd) {
        if self.cleanup_busy {
            return;
        }
        let job = CleanupJobItem {
            path: PathBuf::from(r"C:\"),
            title: cmd.label().to_string(),
            estimated_bytes: 0,
            action: CleanupActionKind::Official(cmd),
        };
        let tx = self.async_tx.clone();
        self.cleanup_busy = true;
        self.set_notice(format!("正在执行官方清理：{} ...", cmd.label()));
        std::thread::spawn(move || {
            let report = execute_cleanup_batch(&[job]);
            let drives = list_windows_drives();
            let backups = list_backups();
            let _ = tx.send(AsyncAiMsg::CleanupDone(report, drives, backups));
        });
    }

    pub(crate) fn restore_backup_at(&mut self, idx: usize) {
        if self.cleanup_busy {
            self.set_notice("已有清理或备份任务进行中，请稍候...");
            return;
        }
        let Some(manifest) = self.backups.get(idx).cloned() else {
            return;
        };
        let tx = self.async_tx.clone();
        self.cleanup_busy = true;
        self.set_notice(format!("正在后台回滚备份 {} ...", manifest.id));
        std::thread::spawn(move || {
            let result = match restore_backup(&manifest) {
                Ok(n) => Ok(format!("已回滚备份 {}（恢复 {} 项）", manifest.id, n)),
                Err(e) => Err(format!("回滚失败：{e}")),
            };
            let backups = list_backups();
            let drives = list_windows_drives();
            let _ = tx.send(AsyncAiMsg::BackupOpDone {
                result,
                backups,
                drives,
            });
        });
    }

    pub(crate) fn delete_backup_at(&mut self, idx: usize) {
        if self.cleanup_busy {
            self.set_notice("已有清理或备份任务进行中，请稍候...");
            return;
        }
        let Some(manifest) = self.backups.get(idx).cloned() else {
            return;
        };
        let tx = self.async_tx.clone();
        self.cleanup_busy = true;
        self.set_notice(format!("正在后台删除备份 {} ...", manifest.id));
        std::thread::spawn(move || {
            let result = match delete_backup(&manifest) {
                Ok(()) => Ok(format!("已删除过期备份 {}", manifest.id)),
                Err(e) => Err(format!("删除备份失败：{e}")),
            };
            let backups = list_backups();
            let drives = list_windows_drives();
            let _ = tx.send(AsyncAiMsg::BackupOpDone {
                result,
                backups,
                drives,
            });
        });
    }

    pub(crate) fn focus_field(
        &mut self,
        field: ActiveField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hovered_node = None;
        self.active_field = field;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn active_field_mut(&mut self) -> Option<&mut String> {
        match self.active_field {
            ActiveField::None => None,
            ActiveField::Filter => Some(&mut self.filter_input),
            ActiveField::BaseUrl => Some(&mut self.base_url_draft),
            ActiveField::ApiKey => Some(&mut self.api_key_draft),
            ActiveField::Model => Some(&mut self.model_draft),
            ActiveField::Budget => Some(&mut self.budget_draft),
        }
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let key = ks.key.as_str();

        if self.active_field == ActiveField::None {
            if key == "backspace" || (ks.modifiers.alt && key == "up") {
                self.navigate_up();
                cx.notify();
            } else if key == "escape" {
                if self.context_menu.is_some() {
                    self.context_menu = None;
                    cx.notify();
                } else if self.show_model_picker {
                    self.show_model_picker = false;
                    cx.notify();
                } else if self.show_settings {
                    self.show_settings = false;
                    cx.notify();
                }
            }
            return;
        }

        if key == "escape" {
            self.active_field = ActiveField::None;
            cx.notify();
            return;
        }

        if key == "enter" {
            if self.active_field == ActiveField::Filter {
                self.filter_idx = None;
                self.recompute_values();
            } else {
                self.save_provider_settings();
            }
            cx.notify();
            return;
        }

        if key == "backspace" {
            if let Some(buf) = self.active_field_mut() {
                if ks.modifiers.control {
                    buf.clear();
                } else {
                    buf.pop();
                }
            }
            cx.notify();
            return;
        }

        if ks.modifiers.control && key.eq_ignore_ascii_case("v") {
            if let Some(clip) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let clean = clip.replace(['\r', '\n'], "").trim().to_string();
                if let Some(buf) = self.active_field_mut() {
                    buf.push_str(&clean);
                }
                cx.notify();
            }
            return;
        }

        if ks.modifiers.control && (key.eq_ignore_ascii_case("u") || key.eq_ignore_ascii_case("a"))
        {
            if let Some(buf) = self.active_field_mut() {
                buf.clear();
            }
            cx.notify();
            return;
        }

        if !ks.modifiers.control && !ks.modifiers.alt {
            if let Some(ch) = ks.key_char.as_deref() {
                if !ch.chars().any(|c| c.is_control()) {
                    if let Some(buf) = self.active_field_mut() {
                        buf.push_str(ch);
                    }
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn handle_canvas_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let st = self.treemap_state.borrow();
        let lx: f32 = f32::from(ev.position.x) - st.origin_x;
        let ly: f32 = f32::from(ev.position.y) - st.origin_y;
        let hit = hit_test(&st.items, lx, ly).map(|it| it.node);
        if hit != self.hovered_node {
            self.hovered_node = hit;
            cx.notify();
        }
    }

    pub(crate) fn handle_canvas_click(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        self.active_field = ActiveField::None;
        let hit_item = {
            let st = self.treemap_state.borrow();
            let lx: f32 = f32::from(ev.position.x) - st.origin_x;
            let ly: f32 = f32::from(ev.position.y) - st.origin_y;
            hit_test(&st.items, lx, ly).copied()
        };
        let Some(item) = hit_item else { return };

        if ev.button == MouseButton::Right {
            self.open_context_menu(item.node, f32::from(ev.position.x), f32::from(ev.position.y));
            cx.notify();
            return;
        }

        if ev.button != MouseButton::Left {
            return;
        }
        self.context_menu = None;

        let now = std::time::Instant::now();
        let is_double = self
            .last_click
            .map(|(n, t)| n == item.node && now.duration_since(t) < Duration::from_millis(360))
            .unwrap_or(false);
        self.last_click = Some((item.node, now));
        self.selected_node = Some(item.node);

        if is_double {
            if item.kind == ItemKind::Group {
                self.navigate_to(item.node);
            } else if let Some(tree) = &self.tree {
                let target = if tree.nodes[item.node as usize].is_dir() {
                    item.node
                } else {
                    tree.nodes[item.node as usize].parent
                };
                if target != space_core::model::NONE {
                    self.navigate_to(target);
                }
            }
        } else if item.kind == ItemKind::DirClosed {
            let mut next = (*self.expanded).clone();
            if !next.remove(&item.node) {
                next.insert(item.node);
            }
            self.expanded = Arc::new(next);
            self.expanded_ver += 1;
        }
        cx.notify();
    }

    pub(crate) fn handle_canvas_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let delta_y: f32 = match ev.delta {
            gpui::ScrollDelta::Lines(p) => p.y,
            gpui::ScrollDelta::Pixels(p) => f32::from(p.y) / 20.0,
        };
        if delta_y < -0.2 {
            self.navigate_up();
            cx.notify();
        } else if delta_y > 0.2 {
            if let Some(hovered) = self.hovered_node {
                self.navigate_to(hovered);
                cx.notify();
            }
        }
    }
}

fn format_budget_input(val: f64) -> String {
    if val <= 0.0 {
        "0".to_string()
    } else if (val.fract()).abs() < 1e-6 {
        format!("{:.0}", val)
    } else {
        format!("{:.2}", val)
    }
}

impl Render for SpaceCleanerApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = AppleTheme::from_mode(self.theme_mode);

        div()
            .id("spacecleaner-root")
            .relative()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_move(cx.listener(Self::handle_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_root_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::handle_root_mouse_up))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.window_bg)
            .text_color(theme.text)
            .font_family("Microsoft YaHei UI")
            .child(self.render_toolbar(theme, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(self.render_sidebar(theme, cx))
                    .child(self.render_splitter(SplitterKind::Left, theme, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(self.render_filter_strip(theme, cx))
                            .child(self.render_nav_bar(theme, cx))
                            .when(self.show_settings, |el| {
                                el.child(self.render_settings_banner(theme, cx))
                            })
                            .child(self.render_main_stage(theme, cx)),
                    )
                    .when(self.show_inspector, |el| {
                        el.child(self.render_splitter(SplitterKind::Right, theme, cx))
                            .child(self.render_inspector(theme, cx))
                    }),
            )
            .child(self.render_status_bar(theme))
            .when_some(self.context_menu, |el, menu| {
                el.child(self.render_context_menu(menu, theme, cx))
            })
    }
}
