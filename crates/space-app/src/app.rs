use crate::theme::{AppleTheme, ThemeMode};
use crate::treemap::{TreemapRenderProps, TreemapState, treemap_canvas};
use gpui::{
    Context, MouseButton, MouseDownEvent, MouseMoveEvent, ScrollWheelEvent, SharedString, Window,
    div, prelude::*, px,
};
use space_ai::context::build_ai_summary;
use space_ai::provider::{PROVIDER_PRESETS, ProviderConfig};
use space_ai::quota::{QuotaSource, QuotaTracker, TokenUsage};
use space_ai::rules::{QuickScanReport, RiskTier, classify_path, quick_scan_tree};
use space_core::filter::{Filter, PRESET_FILTERS};
use space_core::layout::{ItemKind, hit_test};
use space_core::model::{
    DriveInfo, SizeMode, Tree, Values, format_bytes, format_count, list_windows_drives,
    now_unix_secs, open_in_explorer,
};
use space_core::scan::{ScanProgress, ScanResult, scan_path};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MainTab {
    Treemap,
    Ranking,
    QuickRules,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DetailPreset {
    Coarse,
    Balanced,
    Fine,
}

impl DetailPreset {
    fn min_box(self) -> f32 {
        match self {
            Self::Coarse => 22.0,
            Self::Balanced => 12.0,
            Self::Fine => 6.0,
        }
    }

    fn max_depth(self) -> u32 {
        match self {
            Self::Coarse => 3,
            Self::Balanced => 4,
            Self::Fine => 6,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Coarse => "简洁",
            Self::Balanced => "均衡",
            Self::Fine => "精细",
        }
    }
}

struct ActiveScan {
    target: PathBuf,
    progress: Arc<ScanProgress>,
    rx: Receiver<ScanResult>,
}

pub struct SpaceCleanerApp {
    theme_mode: ThemeMode,
    drives: Vec<DriveInfo>,
    tree: Option<Arc<Tree>>,
    vals: Option<Arc<Values>>,
    vals_ver: u64,
    view_root: u32,
    history_back: Vec<u32>,
    expanded: Arc<HashSet<u32>>,
    expanded_ver: u64,
    hovered_node: Option<u32>,
    selected_node: Option<u32>,
    last_click: Option<(u32, std::time::Instant)>,
    filter_idx: Option<usize>,
    include_free: bool,
    include_unknown: bool,
    detail: DetailPreset,
    tab: MainTab,
    show_inspector: bool,
    active_scan: Option<ActiveScan>,
    status_notice: Option<String>,
    quick_report: Option<QuickScanReport>,
    treemap_state: Rc<RefCell<TreemapState>>,
    // AI Provider & Powertools-inspired Quota Tracker
    provider_idx: usize,
    provider: ProviderConfig,
    quota: QuotaTracker,
    ai_preview_tokens: Option<u64>,
}

impl SpaceCleanerApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let drives = list_windows_drives();
        let default_preset = &PROVIDER_PRESETS[0]; // DeepSeek preset by default
        let provider = ProviderConfig::from_preset(default_preset);
        let quota = QuotaTracker::new(
            provider.currency,
            QuotaSource::LocalBudget {
                total_budget: 50.0,
                spent_total: 0.0,
            },
        );

        let mut app = Self {
            theme_mode: ThemeMode::Light,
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
            filter_idx: None,
            include_free: true,
            include_unknown: true,
            detail: DetailPreset::Balanced,
            tab: MainTab::Treemap,
            show_inspector: true,
            active_scan: None,
            status_notice: Some("选择左侧磁盘或快捷目录开始扫描".into()),
            quick_report: None,
            treemap_state: Rc::new(RefCell::new(TreemapState::default())),
            provider_idx: 0,
            provider,
            quota,
            ai_preview_tokens: None,
        };

        // Start a light background poll loop to refresh scanning progress cleanly.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;
            let keep_going = this.update(cx, |app, cx| {
                if app.poll_scan() {
                    cx.notify();
                }
            });
            if keep_going.is_err() {
                break;
            }
        })
        .detach();

        // Automatically scan current working directory on first launch for instant visual feedback.
        if let Ok(cwd) = std::env::current_dir() {
            app.start_scan(cwd);
        }
        app
    }

    fn start_scan(&mut self, target: PathBuf) {
        if let Some(prev) = self.active_scan.take() {
            prev.progress.cancel.store(true, Relaxed);
        }
        let progress = Arc::new(ScanProgress::default());
        let p_clone = progress.clone();
        let path_clone = target.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = scan_path(&path_clone, p_clone);
            let _ = tx.send(res);
        });
        self.active_scan = Some(ActiveScan {
            target: target.clone(),
            progress,
            rx,
        });
        self.status_notice = Some(format!("正在扫描 {} ...", target.display()));
    }

    fn cancel_scan(&mut self) {
        if let Some(scan) = &self.active_scan {
            scan.progress.cancel.store(true, Relaxed);
            self.status_notice = Some("正在取消扫描...".into());
        }
    }

    fn poll_scan(&mut self) -> bool {
        let Some(scan) = &self.active_scan else {
            return false;
        };
        match scan.rx.try_recv() {
            Ok(result) => {
                let target = scan.target.clone();
                self.active_scan = None;
                if let Some(err) = result.error {
                    self.status_notice = Some(err);
                } else if let Some(raw) = result.root {
                    let tree = Arc::new(Tree::from_scan(raw, target.clone()));
                    self.view_root = tree.root;
                    self.history_back.clear();
                    self.expanded = Arc::new(HashSet::new());
                    self.expanded_ver += 1;
                    self.hovered_node = None;
                    self.selected_node = Some(tree.root);
                    self.tree = Some(tree);
                    self.recompute_values();
                    let label = if result.cancelled {
                        format!("已中止扫描（耗时 {} ms）", result.elapsed_ms)
                    } else {
                        format!(
                            "扫描完成：{}（耗时 {:.2}s）",
                            target.display(),
                            result.elapsed_ms as f64 / 1000.0
                        )
                    };
                    self.status_notice = Some(label);
                }
                true
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.active_scan = None;
                self.status_notice = Some("扫描线程意外退出".into());
                true
            }
        }
    }

    fn recompute_values(&mut self) {
        let Some(tree) = &self.tree else { return };
        let filter = match self.filter_idx {
            Some(i) => Filter::parse(PRESET_FILTERS[i].query, now_unix_secs()),
            None => Filter::default(),
        };
        let vals = Arc::new(tree.compute_values(
            SizeMode::OnDisk,
            &filter,
            self.include_free,
            self.include_unknown,
        ));
        // Refresh local rule quick-scan report & estimated AI prompt tokens.
        let report = quick_scan_tree(tree, &vals, 10 * 1024 * 1024);
        let summary = build_ai_summary(tree, &vals, self.view_root, 10 * 1024 * 1024, 25, 25);
        self.ai_preview_tokens = Some(summary.estimated_prompt_tokens());
        self.quick_report = Some(report);
        self.vals = Some(vals);
        self.vals_ver = self.vals_ver.wrapping_add(1);
    }

    fn navigate_to(&mut self, target: u32) {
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

    fn navigate_up(&mut self) {
        let Some(tree) = &self.tree else { return };
        let parent = tree.nodes[self.view_root as usize].parent;
        if parent != space_core::model::NONE {
            self.navigate_to(parent);
        }
    }

    fn navigate_back(&mut self) {
        if let Some(prev) = self.history_back.pop() {
            self.view_root = prev;
            self.selected_node = Some(prev);
            self.hovered_node = None;
            self.expanded = Arc::new(HashSet::new());
            self.expanded_ver += 1;
            self.refresh_ai_preview_estimate();
        }
    }

    fn refresh_ai_preview_estimate(&mut self) {
        if let (Some(tree), Some(vals)) = (&self.tree, &self.vals) {
            let summary = build_ai_summary(tree, vals, self.view_root, 10 * 1024 * 1024, 25, 25);
            self.ai_preview_tokens = Some(summary.estimated_prompt_tokens());
        }
    }

    fn cycle_provider(&mut self) {
        self.provider_idx = (self.provider_idx + 1) % PROVIDER_PRESETS.len();
        let preset = &PROVIDER_PRESETS[self.provider_idx];
        self.provider = ProviderConfig::from_preset(preset);
        let default_budget = if self.provider.currency == space_ai::provider::Currency::Cny {
            50.0
        } else {
            20.0
        };
        self.quota = QuotaTracker::new(
            self.provider.currency,
            QuotaSource::LocalBudget {
                total_budget: default_budget,
                spent_total: 0.0,
            },
        );
    }

    fn simulate_ai_estimate_check(&mut self) {
        // Dry-run budget estimation using the real token count of current disk summary.
        let est_in = self.ai_preview_tokens.unwrap_or(1_200);
        let usage = TokenUsage {
            input_tokens: est_in,
            cache_read_tokens: est_in / 3,
            output_tokens: 650,
            reasoning_tokens: 0,
            ttft_ms: Some(420),
            duration_ms: Some(1_850),
        };
        let cost = self.quota.record_request(
            self.provider.id.clone(),
            self.provider.model.clone(),
            "预估诊断开销（模拟）",
            usage,
            &self.provider.pricing,
            now_unix_secs(),
        );
        self.status_notice = Some(format!(
            "已记录本次预估消耗 {}{:.4}（约 {} tok）",
            self.provider.currency.symbol(),
            cost,
            usage.total_tokens()
        ));
    }

    fn handle_canvas_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let st = self.treemap_state.borrow();
        let lx: f32 = f32::from(ev.position.x) - st.origin_x;
        let ly: f32 = f32::from(ev.position.y) - st.origin_y;
        let hit = hit_test(&st.items, lx, ly).map(|it| it.node);
        if hit != self.hovered_node {
            self.hovered_node = hit;
            cx.notify();
        }
    }

    fn handle_canvas_click(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        let hit_item = {
            let st = self.treemap_state.borrow();
            let lx: f32 = f32::from(ev.position.x) - st.origin_x;
            let ly: f32 = f32::from(ev.position.y) - st.origin_y;
            hit_test(&st.items, lx, ly).copied()
        };
        let Some(item) = hit_item else { return };

        if ev.button == MouseButton::Right {
            self.selected_node = Some(item.node);
            if let Some(tree) = &self.tree {
                if !tree.nodes[item.node as usize].is_pseudo() {
                    let _ = open_in_explorer(&tree.path_of(item.node));
                }
            }
            cx.notify();
            return;
        }

        if ev.button != MouseButton::Left {
            return;
        }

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

    fn handle_canvas_scroll(&mut self, ev: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let delta_y: f32 = match ev.delta {
            gpui::ScrollDelta::Lines(p) => p.y,
            gpui::ScrollDelta::Pages(p) => p.y * 3.0,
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

    fn render_toolbar(&self, theme: AppleTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let quota_snap = self.quota.snapshot();
        let health = theme.quota_health_color(quota_snap.remaining_ratio);
        let can_back = !self.history_back.is_empty();
        let can_up = self
            .tree
            .as_ref()
            .map(|t| t.nodes[self.view_root as usize].parent != space_core::model::NONE)
            .unwrap_or(false);

        let crumbs = self
            .tree
            .as_ref()
            .map(|t| t.breadcrumbs(self.view_root))
            .unwrap_or_default();

        div()
            .w_full()
            .h(px(52.0))
            .px(px(14.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .bg(theme.toolbar_bg)
            .border_b_1()
            .border_color(theme.border)
            .child(
                // Left: Brand + Navigation + Capsule Breadcrumbs
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(8.0))
                            .bg(theme.accent_soft)
                            .text_color(theme.accent)
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("SpaceCleaner"),
                    )
                    .child(
                        div()
                            .id("nav-back")
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .bg(theme.card_muted)
                            .text_sm()
                            .text_color(if can_back {
                                theme.text
                            } else {
                                theme.text_tertiary
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.navigate_back();
                                cx.notify();
                            }))
                            .child("←"),
                    )
                    .child(
                        div()
                            .id("nav-up")
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .bg(theme.card_muted)
                            .text_sm()
                            .text_color(if can_up {
                                theme.text
                            } else {
                                theme.text_tertiary
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.navigate_up();
                                cx.notify();
                            }))
                            .child("↑"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .overflow_hidden()
                            .children(crumbs.into_iter().rev().take(4).rev().enumerate().map(
                                |(idx, (id, label))| {
                                    div()
                                        .id(SharedString::from(format!("crumb-{idx}-{id}")))
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(999.0))
                                        .bg(theme.card_muted)
                                        .text_xs()
                                        .text_color(theme.text_secondary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.navigate_to(id);
                                            cx.notify();
                                        }))
                                        .child(label)
                                },
                            )),
                    ),
            )
            .child(
                // Center: Apple Segmented Control
                div()
                    .p(px(3.0))
                    .rounded(px(9.0))
                    .bg(theme.card_muted)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .children([
                        (MainTab::Treemap, "分布图"),
                        (MainTab::Ranking, "大文件排行"),
                        (MainTab::QuickRules, "安全快筛"),
                    ].into_iter().map(|(tab, title)| {
                        let active = self.tab == tab;
                        div()
                            .id(SharedString::from(format!("tab-{title}")))
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .bg(if active { theme.card_bg } else { theme.card_muted })
                            .text_xs()
                            .font_weight(if active {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(if active {
                                theme.text
                            } else {
                                theme.text_secondary
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tab = tab;
                                cx.notify();
                            }))
                            .child(title)
                    })),
            )
            .child(
                // Right: Powertools-inspired Quota Pill + Theme Toggle
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("quota-pill")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(999.0))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_strong)
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_inspector = !this.show_inspector;
                                cx.notify();
                            }))
                            .child(div().size(px(8.0)).rounded(px(999.0)).bg(health))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(format!("本次 {}", quota_snap.format_session_cost())),
                            )
                            .child(div().w(px(1.0)).h(px(12.0)).bg(theme.border_strong))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(format!("剩余 {}", quota_snap.format_remaining())),
                            ),
                    )
                    .child(
                        div()
                            .id("theme-toggle")
                            .px(px(9.0))
                            .py(px(5.0))
                            .rounded(px(8.0))
                            .bg(theme.card_muted)
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.theme_mode = match this.theme_mode {
                                    ThemeMode::Light => ThemeMode::Dark,
                                    ThemeMode::Dark => ThemeMode::Light,
                                };
                                cx.notify();
                            }))
                            .child(match self.theme_mode {
                                ThemeMode::Light => "深色",
                                ThemeMode::Dark => "浅色",
                            }),
                    ),
            )
    }

    fn render_sidebar(&self, theme: AppleTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let user_profile = std::env::var("USERPROFILE").ok().map(PathBuf::from);
        let cwd = std::env::current_dir().ok();

        div()
            .w(px(236.0))
            .h_full()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .bg(theme.sidebar_bg)
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_tertiary)
                            .child("本地磁盘"),
                    )
                    .children(self.drives.iter().enumerate().map(|(i, drv)| {
                        let used_ratio = if drv.total > 0 {
                            (drv.used as f32 / drv.total as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let bar_color = if used_ratio > 0.88 {
                            theme.danger
                        } else if used_ratio > 0.72 {
                            theme.warning
                        } else {
                            theme.accent
                        };
                        let root = drv.root.clone();
                        let title = if drv.label.is_empty() {
                            format!("本地磁盘 ({}:)", drv.letter)
                        } else {
                            format!("{} ({}:)", drv.label, drv.letter)
                        };
                        div()
                            .id(SharedString::from(format!("drive-{i}")))
                            .p(px(10.0))
                            .rounded(px(10.0))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border)
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.start_scan(root.clone());
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_tertiary)
                                            .child(drv.fs_name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(5.0))
                                    .rounded(px(999.0))
                                    .bg(theme.card_muted)
                                    .child(
                                        div()
                                            .h_full()
                                            .w(px(192.0 * used_ratio))
                                            .rounded(px(999.0))
                                            .bg(bar_color),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(format!(
                                        "可用 {} / 共 {}",
                                        format_bytes(drv.avail),
                                        format_bytes(drv.total)
                                    )),
                            )
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_tertiary)
                            .child("快捷扫描"),
                    )
                    .when_some(user_profile, |el, up| {
                        el.child(
                            div()
                                .id("quick-user-home")
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .bg(theme.card_bg)
                                .border_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.text)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start_scan(up.clone());
                                    cx.notify();
                                }))
                                .child("用户主目录 (%USERPROFILE%)"),
                        )
                    })
                    .when_some(cwd, |el, dir| {
                        el.child(
                            div()
                                .id("quick-cwd")
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .bg(theme.card_bg)
                                .border_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.text)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start_scan(dir.clone());
                                    cx.notify();
                                }))
                                .child("当前工作目录"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_tertiary)
                            .child("视图细节"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(4.0))
                            .children(
                                [
                                    DetailPreset::Coarse,
                                    DetailPreset::Balanced,
                                    DetailPreset::Fine,
                                ]
                                .into_iter()
                                .map(|preset| {
                                    let active = self.detail == preset;
                                    div()
                                        .id(SharedString::from(format!("detail-{}", preset.label())))
                                        .flex_1()
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .bg(if active {
                                            theme.accent_soft
                                        } else {
                                            theme.card_bg
                                        })
                                        .border_1()
                                        .border_color(if active {
                                            theme.accent
                                        } else {
                                            theme.border
                                        })
                                        .flex()
                                        .justify_center()
                                        .text_xs()
                                        .text_color(if active {
                                            theme.accent
                                        } else {
                                            theme.text_secondary
                                        })
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.detail = preset;
                                            cx.notify();
                                        }))
                                        .child(preset.label())
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("toggle-free")
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border)
                            .flex()
                            .justify_between()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.include_free = !this.include_free;
                                this.recompute_values();
                                cx.notify();
                            }))
                            .child("显示可用空间")
                            .child(if self.include_free { "开" } else { "关" }),
                    ),
            )
    }

    fn render_filter_strip(&self, theme: AppleTheme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .px(px(12.0))
            .py(px(8.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .bg(theme.window_bg)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("filter-all")
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(999.0))
                    .bg(if self.filter_idx.is_none() {
                        theme.accent
                    } else {
                        theme.card_muted
                    })
                    .text_xs()
                    .text_color(if self.filter_idx.is_none() {
                        gpui::rgb(0xffffff)
                    } else {
                        theme.text_secondary
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.filter_idx = None;
                        this.recompute_values();
                        cx.notify();
                    }))
                    .child("全部"),
            )
            .children(PRESET_FILTERS.iter().enumerate().map(|(idx, preset)| {
                let active = self.filter_idx == Some(idx);
                div()
                    .id(SharedString::from(format!("preset-{idx}")))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(999.0))
                    .bg(if active {
                        theme.accent
                    } else {
                        theme.card_muted
                    })
                    .text_xs()
                    .text_color(if active {
                        gpui::rgb(0xffffff)
                    } else {
                        theme.text_secondary
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter_idx = Some(idx);
                        this.recompute_values();
                        cx.notify();
                    }))
                    .child(preset.label)
            }))
    }

    fn render_main_stage(&self, theme: AppleTheme, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(scan) = &self.active_scan {
            let files = scan.progress.files.load(Relaxed);
            let dirs = scan.progress.dirs.load(Relaxed);
            let bytes = scan.progress.bytes.load(Relaxed);
            let current = scan
                .progress
                .current_path
                .lock()
                .map(|s| s.clone())
                .unwrap_or_default();
            return div()
                .flex_1()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.window_bg)
                .child(
                    div()
                        .w(px(460.0))
                        .p(px(24.0))
                        .rounded(px(16.0))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.border_strong)
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_base()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text)
                                .child(format!("正在扫描 {}", scan.target.display())),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.text_secondary)
                                .child(format!(
                                    "已发现 {} 个文件 · {} 个目录 · {}",
                                    format_count(files),
                                    format_count(dirs),
                                    format_bytes(bytes)
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.text_tertiary)
                                .overflow_hidden()
                                .child(current),
                        )
                        .child(
                            div()
                                .id("cancel-scan")
                                .w(px(92.0))
                                .py(px(6.0))
                                .rounded(px(8.0))
                                .bg(theme.danger_soft)
                                .flex()
                                .justify_center()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.danger)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_scan();
                                    cx.notify();
                                }))
                                .child("停止扫描"),
                        ),
                )
                .into_any_element();
        }

        let (Some(tree), Some(vals)) = (&self.tree, &self.vals) else {
            return div()
                .flex_1()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.text_secondary)
                .child("请选择左侧磁盘或目录开始分析")
                .into_any_element();
        };

        match self.tab {
            MainTab::Treemap => {
                let canvas_el = treemap_canvas(TreemapRenderProps {
                    tree: tree.clone(),
                    vals: vals.clone(),
                    view_root: self.view_root,
                    max_depth: self.detail.max_depth(),
                    min_box: self.detail.min_box(),
                    vals_ver: self.vals_ver,
                    expanded: self.expanded.clone(),
                    expanded_ver: self.expanded_ver,
                    hovered: self.hovered_node,
                    selected: self.selected_node,
                    theme,
                    state: self.treemap_state.clone(),
                });

                div()
                    .id("treemap-container")
                    .flex_1()
                    .size_full()
                    .p(px(10.0))
                    .bg(theme.window_bg)
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        this.handle_canvas_move(ev, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            this.handle_canvas_click(ev, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            this.handle_canvas_click(ev, cx);
                        }),
                    )
                    .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                        this.handle_canvas_scroll(ev, cx);
                    }))
                    .child(canvas_el)
                    .into_any_element()
            }
            MainTab::Ranking => {
                let top_files = tree.top_largest_files(self.view_root, SizeMode::OnDisk, 20);
                let total = vals.size[self.view_root as usize].max(1);
                div()
                    .flex_1()
                    .size_full()
                    .p(px(16.0))
                    .bg(theme.window_bg)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("当前范围最大单文件（Top 20，防止巨型转储/模型隐身）"),
                    )
                    .children(top_files.into_iter().enumerate().map(|(idx, (id, bytes))| {
                        let path = tree.path_of(id);
                        let pct = (bytes as f64 / total as f64) * 100.0;
                        let rule = classify_path(&path);
                        let badge = rule.as_ref().map(|r| (r.tier, r.title));
                        div()
                            .id(SharedString::from(format!("rank-{idx}-{id}")))
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(10.0))
                            .bg(theme.card_muted)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_node = Some(id);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(tree.nodes[id as usize].name.to_string()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_tertiary)
                                            .overflow_hidden()
                                            .child(path.to_string_lossy().into_owned()),
                                    ),
                            )
                            .when_some(badge, |el, (tier, title)| {
                                let (bg, fg) = match tier {
                                    RiskTier::Redline => (theme.danger_soft, theme.danger),
                                    RiskTier::Tier0Safe => (theme.success_soft, theme.success),
                                    RiskTier::Tier1Caution => (theme.warning_soft, theme.warning),
                                    RiskTier::Tier2Confirm => (theme.accent_soft, theme.accent),
                                };
                                el.child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded(px(999.0))
                                        .bg(bg)
                                        .text_xs()
                                        .text_color(fg)
                                        .child(title),
                                )
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(format!("{} ({pct:.1}%)", format_bytes(bytes))),
                            )
                    }))
                    .into_any_element()
            }
            MainTab::QuickRules => {
                let report = self.quick_report.clone().unwrap_or_default();
                let total_rec = report.total_reclaimable_bytes();
                let mut rows = Vec::new();
                rows.extend(report.tier0.into_iter().take(8));
                rows.extend(report.tier1.into_iter().take(6));
                rows.extend(report.tier2.into_iter().take(6));

                div()
                    .flex_1()
                    .size_full()
                    .p(px(16.0))
                    .bg(theme.window_bg)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .p(px(12.0))
                            .rounded(px(12.0))
                            .bg(theme.card_muted)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(format!(
                                        "本地规则初筛（零 Token）：可评估约 {}",
                                        format_bytes(total_rec)
                                    )),
                            )
                            .child(
                                div()
                                    .px(px(9.0))
                                    .py(px(3.0))
                                    .rounded(px(999.0))
                                    .bg(theme.danger_soft)
                                    .text_xs()
                                    .text_color(theme.danger)
                                    .child(format!(
                                        "安全红线已保护 {} 处关键目录",
                                        report.protected_redline_count
                                    )),
                            ),
                    )
                    .when(rows.is_empty(), |el| {
                        el.child(
                            div()
                                .p(px(20.0))
                                .text_xs()
                                .text_color(theme.text_secondary)
                                .child("当前范围内未命中 >=10MB 的常见缓存/转储规则；可扫整盘或结合 AI 逐案研判。"),
                        )
                    })
                    .children(rows.into_iter().enumerate().map(|(idx, cand)| {
                        let (tier_label, bg, fg) = match cand.tier {
                            RiskTier::Tier0Safe => ("Tier 0 安全缓存", theme.success_soft, theme.success),
                            RiskTier::Tier1Caution => ("Tier 1 低风险", theme.warning_soft, theme.warning),
                            RiskTier::Tier2Confirm => ("Tier 2 需确认", theme.accent_soft, theme.accent),
                            RiskTier::Redline => ("安全红线", theme.danger_soft, theme.danger),
                        };
                        div()
                            .id(SharedString::from(format!("rule-{idx}")))
                            .p(px(10.0))
                            .rounded(px(10.0))
                            .bg(theme.card_muted)
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .px(px(7.0))
                                                    .py(px(2.0))
                                                    .rounded(px(999.0))
                                                    .bg(bg)
                                                    .text_xs()
                                                    .text_color(fg)
                                                    .child(tier_label),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(theme.text)
                                                    .child(cand.title),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(format_bytes(cand.bytes)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_tertiary)
                                    .child(cand.path),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(format!(
                                        "副作用：{} · 建议：{}",
                                        cand.side_effect, cand.recommended_action
                                    )),
                            )
                    }))
                    .into_any_element()
            }
        }
    }

    fn render_inspector(&self, theme: AppleTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.quota.snapshot();
        let health = theme.quota_health_color(snap.remaining_ratio);
        let ratio = snap.remaining_ratio.unwrap_or(0.0);

        let selected_card = if let (Some(tree), Some(vals), Some(id)) =
            (&self.tree, &self.vals, self.selected_node)
        {
            let node = &tree.nodes[id as usize];
            let path = tree.path_of(id);
            let size = vals.size[id as usize];
            let files = vals.files[id as usize];
            let total = vals.size[self.view_root as usize].max(1);
            let pct = (size as f64 / total as f64) * 100.0;
            let rule = if node.is_pseudo() {
                None
            } else {
                classify_path(&path)
            };
            let open_path = path.clone();

            div()
                .p(px(12.0))
                .rounded(px(12.0))
                .bg(theme.card_bg)
                .border_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_tertiary)
                        .child("选中项检查器"),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(node.name.to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_secondary)
                        .child(format!(
                            "占用 {}（{pct:.1}%）· {} 个文件",
                            format_bytes(size),
                            format_count(files)
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_tertiary)
                        .child(path.to_string_lossy().into_owned()),
                )
                .when_some(rule, |el, r| {
                    let (bg, fg) = match r.tier {
                        RiskTier::Redline => (theme.danger_soft, theme.danger),
                        RiskTier::Tier0Safe => (theme.success_soft, theme.success),
                        RiskTier::Tier1Caution => (theme.warning_soft, theme.warning),
                        RiskTier::Tier2Confirm => (theme.accent_soft, theme.accent),
                    };
                    el.child(
                        div()
                            .p(px(8.0))
                            .rounded(px(8.0))
                            .bg(bg)
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(fg)
                                    .child(r.title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(r.side_effect),
                            ),
                    )
                })
                .when(!node.is_pseudo(), |el| {
                    el.child(
                        div()
                            .id("open-explorer")
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(theme.card_muted)
                            .flex()
                            .justify_center()
                            .text_xs()
                            .text_color(theme.text)
                            .cursor_pointer()
                            .on_click(move |_, _, _| {
                                let _ = open_in_explorer(&open_path);
                            })
                            .child("在资源管理器中定位"),
                    )
                })
                .into_any_element()
        } else {
            div()
                .p(px(12.0))
                .rounded(px(12.0))
                .bg(theme.card_bg)
                .border_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.text_secondary)
                .child("点击左侧 Treemap 方块查看详情")
                .into_any_element()
        };

        div()
            .w(px(304.0))
            .h_full()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .bg(theme.sidebar_bg)
            .border_l_1()
            .border_color(theme.border)
            .child(
                // Powertools-inspired Quota & Usage Card
                div()
                    .p(px(12.0))
                    .rounded(px(12.0))
                    .bg(theme.card_bg)
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_tertiary)
                                    .child("AI 额度与本次消耗"),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(999.0))
                                    .bg(theme.card_muted)
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(snap.source_label),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .p(px(9.0))
                                    .rounded(px(9.0))
                                    .bg(theme.card_muted)
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_secondary)
                                            .child("本次使用额度"),
                                    )
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(snap.format_session_cost()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_tertiary)
                                            .child(format!(
                                                "{} · {} 次",
                                                snap.format_session_tokens(),
                                                snap.session_requests
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .p(px(9.0))
                                    .rounded(px(9.0))
                                    .bg(theme.card_muted)
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_secondary)
                                            .child("剩余额度"),
                                    )
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(health)
                                            .child(snap.format_remaining()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_tertiary)
                                            .child(match snap.cache_hit_percent {
                                                Some(p) => format!("缓存命中 {p:.0}%"),
                                                None => "缓存命中 --".to_string(),
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.0))
                            .rounded(px(999.0))
                            .bg(theme.card_muted)
                            .child(
                                div()
                                    .h_full()
                                    .w(px(252.0 * ratio))
                                    .rounded(px(999.0))
                                    .bg(health),
                            ),
                    )
                    .child(
                        div()
                            .id("switch-provider")
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(theme.card_muted)
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_provider();
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(format!("{} · {}", self.provider.name, self.provider.model)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.accent)
                                    .child("切换 ↻"),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_tertiary)
                            .child(format!(
                                "协议：{} · 当前摘要约 {} tok",
                                self.provider.protocol.display_name(),
                                self.ai_preview_tokens.unwrap_or(0)
                            )),
                    )
                    .child(
                        div()
                            .id("simulate-cost")
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .bg(theme.accent)
                            .flex()
                            .justify_center()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(gpui::rgb(0xffffff))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.simulate_ai_estimate_check();
                                cx.notify();
                            }))
                            .child("预估本次 AI 诊断消耗（模拟记账）"),
                    ),
            )
            .child(selected_card)
    }

    fn render_status_bar(&self, theme: AppleTheme) -> impl IntoElement {
        let hover_text = if let (Some(tree), Some(vals), Some(id)) =
            (&self.tree, &self.vals, self.hovered_node)
        {
            let p = tree.path_of(id);
            let s = vals.size[id as usize];
            let total = vals.size[self.view_root as usize].max(1);
            format!(
                "{}  ·  {} ({:.1}%)",
                p.display(),
                format_bytes(s),
                (s as f64 / total as f64) * 100.0
            )
        } else {
            self.status_notice
                .clone()
                .unwrap_or_else(|| "双击目录钻入 · 滚轮缩放层级 · 右键在资源管理器中定位".into())
        };

        div()
            .w_full()
            .h(px(28.0))
            .px(px(14.0))
            .flex()
            .items_center()
            .justify_between()
            .bg(theme.toolbar_bg)
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.text_secondary)
                    .overflow_hidden()
                    .child(hover_text),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.text_tertiary)
                    .child("单击选中/展开 · 双击进入 · 右键定位"),
            )
    }
}

impl Render for SpaceCleanerApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = AppleTheme::from_mode(self.theme_mode);

        div()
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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(self.render_filter_strip(theme, cx))
                            .child(self.render_main_stage(theme, cx)),
                    )
                    .when(self.show_inspector, |el| {
                        el.child(self.render_inspector(theme, cx))
                    }),
            )
            .child(self.render_status_bar(theme))
    }
}
