mod analysis;
pub(crate) mod assistant;
mod cleanup;
use space_ai::dev_cache;
pub(crate) mod dialogue;
pub(crate) mod explorer;
pub(crate) mod impact;
mod input;
pub(crate) mod insights;
mod opportunities;
mod recycle;
mod settings;
pub(crate) mod smart_clean;
pub(crate) mod trends;
pub(crate) mod workspace;
use crate::theme::{AppleTheme, ThemeMode};
use crate::treemap::TreemapState;
pub(crate) use cleanup::{CleanupPage, Confirmation};
use gpui::{
    ClipboardItem, Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ScrollEvent, Window, div, prelude::*,
};
use space_ai::cleaner::{
    BackupManifest, CleanupActionKind, CleanupBatchReport, CleanupJobItem, CleanupProgress,
    JunctionManifest, OfficialCmd, RecycleEntry, delete_backup, execute_scanned_batch,
    list_backups, list_junctions, restore_backup, restore_junction,
};
use space_ai::client::{
    AiAnalysisResult, RemoteBalanceResult, fetch_remote_models, query_remote_balance,
};
use space_ai::context::build_ai_summary;
use space_ai::discovery::DiscoveredProvider;
use space_ai::provider::{PROVIDER_PRESETS, ProviderConfig};
use space_ai::quota::{QuotaSource, QuotaTracker, UsageRange, format_tokens};
use space_ai::rules::{RiskTier, check_hard_redline, classify_path, quick_scan_tree};
use space_ai::store::{
    PersistedConfig, account, load_config, overlaps, read_private, save_config, tariff,
    write_private,
};
use space_core::dupes::{DupProgress, DuplicateGroup, collect_filtered, find_duplicates};
use space_core::elevation::{is_elevated, relaunch_as_admin};
use space_core::filter::{Filter, PRESET_FILTERS};
use space_core::history::{FolderChange, capture_snapshot, compute_changes, save_snapshot};
use space_core::layout::hit_test;
use space_core::model::{
    DriveInfo, SizeMode, Tree, Values, format_bytes, list_windows_drives, now_unix_secs,
    open_file_default, open_in_explorer, show_file_properties,
};
use space_core::scan::{ReadErrors, ScanProgress, scan_path_with_options};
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
    Software,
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

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum SettingsTab {
    #[default]
    AiService,
    Prompt,
    Preferences,
    Rules,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ActiveField {
    None,
    Filter,
    BaseUrl,
    ApiKey,
    Model,
    Budget,
    ModelSearch,
    Question,
    Goal,
    PlanRequest,
    InputPrice,
    OutputPrice,
    CachePrice,
    SystemPrompt,
    AuditPrompt,
    ExtraContext,
}

#[derive(Clone, Debug)]
pub(crate) struct SelectableCleanupItem {
    pub(crate) node: u32,
    pub(crate) identity: Option<space_ai::cleaner::FileIdentity>,
    pub(crate) modified: i64,
    pub(crate) created: i64,
    pub(crate) software: String,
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
    pub(crate) plan_question: Option<String>,
    pub(crate) started: std::time::Instant,
    pub(crate) analyze: bool,
    pub(crate) target: PathBuf,
    pub(crate) progress: Arc<ScanProgress>,
    rx: Receiver<Result<workspace::CompletedScan, String>>,
}

pub(crate) struct ActiveDupes {
    pub(crate) scope: u32,
    pub(crate) started: std::time::Instant,
    pub(crate) progress: Arc<DupProgress>,
    rx: Receiver<(Vec<DuplicateGroup>, Vec<Vec<PathBuf>>)>,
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
}

pub(crate) struct AiProgressState {
    pub(crate) cancel: space_ai::client::Cancel,
    pub(crate) detail: String,
    pub(crate) started: std::time::Instant,
}

pub(crate) struct AnalysisTarget {
    // A node ID belongs to one scan only. The report can outlive that scan.
    pub(crate) node: Option<u32>,
    pub(crate) single: bool,
}

pub(crate) enum AsyncAiMsg {
    Period(u64, Result<trends::Comparison, String>),
    DriveHistory(char, Vec<space_ai::timeline::Sample>),
    Timeline(
        std::sync::Weak<Tree>,
        Result<Vec<space_ai::timeline::Sample>, String>,
    ),
    CleanupRejected(String),
    Analysis(Box<assistant::Event>),
    Models(u64, Result<Vec<String>, String>),
    Balance(u64, bool, Result<RemoteBalanceResult, String>),
    ElevationDone(Result<(), String>),
    BackupOpDone {
        result: Result<String, String>,
        backups: Vec<BackupManifest>,
        drives: Vec<DriveInfo>,
    },
    JunctionOpDone {
        result: Result<String, String>,
        junctions: Vec<JunctionManifest>,
        drives: Vec<DriveInfo>,
    },
    RecycleListed(u64, Result<(Vec<RecycleEntry>, usize), String>),
    RecycleOpDone {
        result: Result<(), String>,
        entry: RecycleEntry,
        permanent: bool,
        drives: Vec<DriveInfo>,
        delta: Option<i128>,
    },
    CleanupDone(CleanupBatchReport, Vec<DriveInfo>, Vec<BackupManifest>),
}

pub struct SpaceCleanerApp {
    pub(crate) view_jobs: workspace::ViewJobs,
    pub(crate) impact: impact::Impact,
    pub(crate) trends: trends::Trends,
    pub(crate) insights: insights::Insights,
    pub(crate) comparison_exclusions: usize,
    pub(crate) assistant: assistant::Assistant,
    pub(crate) explorer: explorer::Explorer,
    pub(crate) prices: [String; 3],
    pub(crate) close_pending: bool,
    pub(crate) interrupted: Vec<String>,
    pub(crate) quit_when_done: bool,
    pub(crate) scan_errors: ReadErrors,
    pub(crate) viewport: (f32, f32),
    pub(crate) show_sidebar: bool,
    pub(crate) show_quota: bool,
    pub(crate) quota_range: UsageRange,
    pub(crate) show_filters: bool,
    pub(crate) edit: input::EditState,
    pub(crate) draft: ProviderConfig,
    pub(crate) draft_preset: usize,
    pub(crate) saved_key: String,
    pub(crate) model_search: String,
    pub(crate) models_busy: bool,
    pub(crate) balance_busy: bool,
    models_epoch: u64,
    balance_epoch: u64,
    pub(crate) history_forward: Vec<u32>,
    pub(crate) full_values: Option<Arc<Values>>,
    pub(crate) scans: workspace::ScanCache,
    pub(crate) background_scan: Option<ActiveScan>,
    pub(crate) rank_limit: usize,
    pub(crate) rank_desc: bool,
    pub(crate) ranking_cache: Option<workspace::Ranking>,
    pub(crate) dup_scope: Option<u32>,
    pub(crate) dup_limit: usize,
    pub(crate) changes_limit: usize,
    pub(crate) expanded_dupes: HashSet<usize>,
    pub(crate) toast_until: Option<std::time::Instant>,
    pub(crate) undo_pending: Option<String>,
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
    pub(crate) applied_query: String,
    pub(crate) filter_idx: Option<usize>,
    pub(crate) show_drives: bool,
    pub(crate) detail: DetailPreset,
    pub(crate) tab: MainTab,
    pub(crate) show_inspector: bool,
    pub(crate) show_settings: bool,
    pub(crate) settings_tab: SettingsTab,
    pub(crate) prompt_draft: space_ai::store::PromptConfig,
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
    pub(crate) analysis_id: u64,
    pub(crate) analysis_target: Option<AnalysisTarget>,
    pub(crate) show_result: bool,
    pub(crate) ai_progress: Option<AiProgressState>,
    pub(crate) ai_blocked_redlines: usize,
    pub(crate) ai_matches: Vec<String>,
    pub(crate) ai_manual: HashSet<u32>,
    async_tx: Sender<AsyncAiMsg>,
    async_rx: Receiver<AsyncAiMsg>,

    // Phase 4: Safe Cleanup & Backups
    pub(crate) protected_count: usize,
    pub(crate) cleanup_page: CleanupPage,
    pub(crate) low_only: bool,
    pub(crate) ai_only: bool,
    pub(crate) dup_only: bool,
    pub(crate) open_clean_groups: HashSet<smart_clean::CleanGroup>,
    pub(crate) confirmation: Option<Confirmation>,
    pub(crate) cleanup_progress: Arc<CleanupProgress>,
    pub(crate) cleanup_history: Vec<CleanupBatchReport>,
    pub(crate) parked: std::collections::BTreeMap<PathBuf, Vec<SelectableCleanupItem>>,
    pub(crate) duplicate_guards: HashSet<Vec<PathBuf>>,
    pub(crate) conflict: space_ai::cleaner::Conflict,
    pub(crate) stale_tree: bool,
    pub(crate) cleanup_items: Vec<SelectableCleanupItem>,
    pub(crate) cleanup_busy: bool,
    pub(crate) running_blockers: Vec<String>,
    pub(crate) backups: Vec<BackupManifest>,
    pub(crate) junctions: Vec<JunctionManifest>,
    pub(crate) recycle: recycle::RecycleState,
    pub(crate) show_transfers: bool,
    pub(crate) show_junctions: bool,
    pub(crate) show_official_tools: bool,
}

pub(crate) const DUP_MIN_PRESETS: &[(u64, &str)] = &[
    (1 << 20, "≥ 1 MB"),
    (10 << 20, "≥ 10 MB"),
    (100 << 20, "≥ 100 MB"),
    (64 << 10, "≥ 64 KB"),
];

fn diagnosis_dup_preset(file_count: u32) -> usize {
    if file_count <= 150_000 { 3 } else { 0 }
}

impl SpaceCleanerApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let drives = list_windows_drives();
        let elevated = is_elevated();
        let mut persisted = load_config();
        let api_key_draft = persisted.decrypt_api_key();
        let discovered_providers = Vec::new();
        let active_discovered_label = None;
        // Ensure available_models is always populated for the model dropdown list.
        if persisted.provider.available_models.is_empty() {
            let mut models = Vec::new();
            if !persisted.provider.model.trim().is_empty() {
                models.push(persisted.provider.model.clone());
            }
            if let Some(preset) = PROVIDER_PRESETS
                .iter()
                .find(|p| p.id == persisted.provider.id)
            {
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
        let backups = list_backups();
        let junctions = list_junctions();
        let (async_tx, async_rx) = mpsc::channel();

        let (left, right) = persisted.panel_widths.unwrap_or((200., 360.));
        let interrupted = space_core::elevation::app_data_dir()
            .join("operation.pending")
            .exists();
        let cleanup_history: Vec<CleanupBatchReport> =
            read_private("cleanup.dat").unwrap_or_default();
        let mut app = Self {
            view_jobs: Default::default(),
            impact: impact::Impact::load(&cleanup_history),
            trends: Default::default(),
            insights: insights::Insights::from_defaults(persisted.prefs.planning.as_ref()),
            comparison_exclusions: 0,
            assistant: assistant::Assistant {
                preview_first: persisted.prefs.preview_first,
                ..assistant::Assistant::load()
            },
            explorer: Default::default(),
            prices: Default::default(),
            close_pending: false,
            interrupted: read_private("operation.pending").unwrap_or_default(),
            quit_when_done: false,
            scan_errors: Default::default(),
            viewport: (1340., 840.),
            show_sidebar: true,
            show_quota: false,
            quota_range: UsageRange::Session,
            show_filters: false,
            edit: Default::default(),
            draft: persisted.provider.clone(),
            draft_preset: persisted.active_preset_idx,
            saved_key: api_key_draft.clone(),
            model_search: String::new(),
            models_busy: false,
            balance_busy: false,
            models_epoch: 0,
            balance_epoch: 0,
            history_forward: Vec::new(),
            full_values: None,
            scans: Default::default(),
            background_scan: None,
            rank_limit: 50,
            rank_desc: true,
            dup_scope: None,
            dup_limit: 25,
            changes_limit: 40,
            expanded_dupes: HashSet::new(),
            toast_until: None,
            undo_pending: None,
            focus_handle,
            active_field: ActiveField::None,
            theme_mode: if persisted.prefs.dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            elevated,
            prefer_mft: true,
            elev_busy: false,
            last_used_mft: false,
            sidebar_width: left.clamp(160., 420.),
            inspector_width: right.clamp(250., 560.),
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
            applied_query: String::new(),
            ranking_cache: Default::default(),
            filter_idx: None,
            show_drives: false,
            detail: DetailPreset::Balanced,
            tab: MainTab::Treemap,
            show_inspector: true,
            show_settings: false,
            settings_tab: SettingsTab::AiService,
            prompt_draft: persisted.prefs.prompt.clone(),
            show_model_picker: false,
            settings_feedback: None,
            active_scan: None,
            status_notice: Some(
                if interrupted {
                    "上次文件操作未完成，请检查备份并重新扫描"
                } else {
                    "选择磁盘或文件夹开始扫描"
                }
                .into(),
            ),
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
            analysis_id: 0,
            analysis_target: None,
            show_result: false,
            ai_progress: None,
            ai_blocked_redlines: 0,
            ai_matches: Vec::new(),
            ai_manual: HashSet::new(),
            async_tx,
            async_rx,
            protected_count: 0,
            cleanup_page: CleanupPage::Suggestions,
            low_only: false,
            ai_only: false,
            dup_only: false,
            open_clean_groups: Default::default(),
            confirmation: None,
            cleanup_progress: Default::default(),
            cleanup_history,
            parked: Default::default(),
            duplicate_guards: Default::default(),
            conflict: Default::default(),
            stale_tree: false,
            cleanup_items: Vec::new(),
            cleanup_busy: false,
            running_blockers: Vec::new(),
            backups,
            junctions,
            recycle: Default::default(),
            show_transfers: false,
            show_junctions: false,
            show_official_tools: false,
        };

        cx.spawn(async move |this, cx| {
            loop {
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
            }
        })
        .detach();

        app.load_drive_history();
        // Also accept a folder dropped onto the executable in Explorer.
        if let Some(path) = std::env::args_os()
            .nth(1)
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
        {
            app.start_scan(std::path::absolute(&path).unwrap_or(path));
        }
        app
    }

    pub(crate) fn set_notice(&mut self, msg: impl Into<String>) {
        self.undo_pending = None;
        self.toast_until = Some(std::time::Instant::now() + Duration::from_secs(3));
        self.hovered_node = None;
        self.status_notice = Some(msg.into());
    }

    pub(crate) fn set_settings_notice(&mut self, is_err: bool, msg: impl Into<String>) {
        let s = msg.into();
        self.hovered_node = None;
        self.settings_feedback = Some((is_err, s.clone()));
        self.status_notice = Some(s);
    }
}
fn format_budget_input(val: f64) -> String {
    val.max(0.).to_string()
}

impl Render for SpaceCleanerApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        self.viewport = (size.width.into(), size.height.into());
        self.fit_panels();
        if self.active_scan.is_none() {
            self.prepare_view(cx);
            if !self.view_jobs.filtering() {
                self.list_rows();
            }
        }
        let mut theme = AppleTheme::from_mode(self.theme_mode);
        theme.spacing = match self.persisted.prefs.density {
            space_ai::store::Density::Compact => 3.,
            space_ai::store::Density::Standard => 5.,
            space_ai::store::Density::Comfortable => 7.,
        };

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
                    .when(self.show_sidebar, |el| {
                        el.child(self.render_sidebar(theme, cx))
                            .child(self.render_splitter(SplitterKind::Left, theme, cx))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .when(
                                self.tree.is_some()
                                    && !matches!(self.tab, MainTab::Cleanup | MainTab::Software),
                                |el| el.child(self.render_nav_bar(theme, cx)),
                            )
                            .child(self.render_main_stage(theme, cx)),
                    )
                    .when(self.show_inspector, |el| {
                        el.child(self.render_splitter(SplitterKind::Right, theme, cx))
                            .child(self.render_inspector(theme, cx))
                    }),
            )
            .child(self.render_status_bar(theme, cx))
            .when(self.toast_until.is_some(), |el| {
                el.child(self.render_toast(theme, cx))
            })
            .when_some(self.context_menu, |el, menu| {
                el.child(self.render_context_menu(menu, theme, cx))
            })
            .when(self.show_quota, |el| el.child(self.render_quota(theme, cx)))
            .when(self.show_drives, |el| {
                el.child(self.render_drives(theme, cx))
            })
            .when(self.show_settings, |el| {
                el.child(self.render_settings(theme, cx))
            })
            .when(self.close_pending, |el| {
                el.child(self.close_dialog(theme, cx))
            })
            .when_some(self.confirmation.as_ref(), |el, c| {
                el.child(self.render_confirmation(c, theme, cx))
            })
    }
}
