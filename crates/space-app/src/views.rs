use crate::app::{
    ActiveField, ContextMenuState, DUP_MIN_PRESETS, DetailPreset, MainTab, SpaceCleanerApp,
    SplitterKind,
};
use crate::markdown::render_markdown;
use crate::theme::{AppleTheme, ThemeMode};
use crate::treemap::{TreemapRenderProps, treemap_canvas};
use gpui::{
    Context, CursorStyle, MouseButton, MouseDownEvent, MouseMoveEvent, ScrollEvent, SharedString,
    div, prelude::*, px,
};
use space_ai::cleaner::{CleanupActionKind, OfficialCmd};
use space_ai::provider::{PROVIDER_PRESETS, ReasoningEffort};
use space_ai::rules::{RiskTier, check_hard_redline, classify_path};
use space_core::filter::PRESET_FILTERS;
use space_core::model::{
    SizeMode, format_bytes, format_count, open_in_explorer, show_file_properties,
};
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;

impl SpaceCleanerApp {
    pub(crate) fn render_toolbar(
        &self,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let quota_snap = self.quota.snapshot();
        let health = theme.quota_health_color(quota_snap.remaining_ratio);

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
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                if this.hovered_node.is_some() {
                    this.hovered_node = None;
                    cx.notify();
                }
            }))
            .child(
                // Left: Crisp Apple Squircle Brand Logo + App Name
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(render_brand_logo())
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("SpaceCleaner"),
                    ),
            )
            .child(
                // Center: Apple Segmented Control (5 views)
                div()
                    .p(px(3.0))
                    .rounded(px(9.0))
                    .bg(theme.card_muted)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .children(
                        [
                            (MainTab::Treemap, "分布图"),
                            (MainTab::Ranking, "大文件"),
                            (MainTab::Changes, "增量"),
                            (MainTab::Dupes, "重复"),
                            (MainTab::Cleanup, "安全清理"),
                        ]
                        .into_iter()
                        .map(|(tab, title)| {
                            let active = self.tab == tab;
                            div()
                                .id(SharedString::from(format!("tab-{title}")))
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(7.0))
                                .bg(if active {
                                    theme.card_bg
                                } else {
                                    theme.card_muted
                                })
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
                                .hover(|s| s.opacity(0.84))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.context_menu = None;
                                    this.tab = tab;
                                    cx.notify();
                                }))
                                .child(title)
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(if self.elevated {
                        div()
                            .id("mft-mode-toggle")
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(999.0))
                            .bg(if self.prefer_mft {
                                theme.success_soft
                            } else {
                                theme.card_muted
                            })
                            .border_1()
                            .border_color(if self.prefer_mft {
                                theme.success
                            } else {
                                theme.border_strong
                            })
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if self.prefer_mft {
                                theme.success
                            } else {
                                theme.text_secondary
                            })
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.8))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_mft_mode();
                                cx.notify();
                            }))
                            .child(if self.prefer_mft {
                                "MFT 极速 · 开"
                            } else {
                                "MFT 极速 · 关"
                            })
                            .into_any_element()
                    } else {
                        div()
                            .id("elevate-btn")
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(999.0))
                            .bg(theme.warning_soft)
                            .border_1()
                            .border_color(theme.warning)
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.warning)
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.8))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.trigger_uac_relaunch();
                                cx.notify();
                            }))
                            .child(if self.elev_busy {
                                "授权切换中..."
                            } else {
                                "提权启用 MFT"
                            })
                            .into_any_element()
                    })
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
                            .gap(px(7.0))
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.84))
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
                            .id("api-settings-btn")
                            .px(px(9.0))
                            .py(px(5.0))
                            .rounded(px(8.0))
                            .bg(if self.show_settings {
                                theme.accent_soft
                            } else {
                                theme.card_muted
                            })
                            .text_xs()
                            .text_color(if self.show_settings {
                                theme.accent
                            } else {
                                theme.text_secondary
                            })
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.84))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_settings = !this.show_settings;
                                cx.notify();
                            }))
                            .child("API设置"),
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
                            .hover(|s| s.opacity(0.84))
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

    pub(crate) fn render_splitter(
        &self,
        kind: SplitterKind,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dragging = self.splitter_drag.map(|d| d.kind == kind).unwrap_or(false);
        let id = match kind {
            SplitterKind::Left => "splitter-left",
            SplitterKind::Right => "splitter-right",
        };
        div()
            .id(id)
            .w(px(5.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeColumn)
            .bg(if dragging {
                theme.accent_soft
            } else {
                theme.window_bg
            })
            .hover(|s| s.bg(theme.accent_soft))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.start_splitter_drag(kind, ev);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w(px(1.0))
                    .h_full()
                    .bg(if dragging {
                        theme.accent
                    } else {
                        theme.border
                    }),
            )
    }

    pub(crate) fn render_nav_bar(
        &self,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
        let summary_text = match (&self.tree, &self.vals) {
            (Some(_), Some(vals)) => format!(
                "{} · {} 个文件",
                format_bytes(vals.size[self.view_root as usize]),
                format_count(vals.files[self.view_root as usize])
            ),
            _ => String::new(),
        };

        div()
            .w_full()
            .px(px(12.0))
            .py(px(6.0))
            .bg(theme.toolbar_bg)
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .id("nav-back")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(7.0))
                            .bg(theme.card_muted)
                            .text_xs()
                            .text_color(if can_back {
                                theme.text
                            } else {
                                theme.text_tertiary
                            })
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.8))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.navigate_back();
                                cx.notify();
                            }))
                            .child("← 返回"),
                    )
                    .child(
                        div()
                            .id("nav-up")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(7.0))
                            .bg(theme.card_muted)
                            .text_xs()
                            .text_color(if can_up {
                                theme.text
                            } else {
                                theme.text_tertiary
                            })
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.8))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.navigate_up();
                                cx.notify();
                            }))
                            .child("↑ 上一级"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .overflow_hidden()
                            .children(crumbs.into_iter().rev().take(5).rev().enumerate().map(
                                |(idx, (id, label))| {
                                    div()
                                        .id(SharedString::from(format!("crumb-{idx}-{id}")))
                                        .px(px(8.0))
                                        .py(px(2.0))
                                        .rounded(px(999.0))
                                        .bg(theme.card_muted)
                                        .text_xs()
                                        .text_color(theme.text_secondary)
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.8))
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
                div()
                    .text_xs()
                    .text_color(theme.text_tertiary)
                    .child(summary_text),
            )
    }

    pub(crate) fn render_sidebar(
        &self,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let user_profile = std::env::var("USERPROFILE").ok().map(PathBuf::from);
        let cwd = std::env::current_dir().ok();

        let bar_full_w = (self.sidebar_width - 46.0).max(60.0);

        div()
            .id("sidebar-scroll")
            .w(px(self.sidebar_width))
            .h_full()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .bg(theme.sidebar_bg)
            .overflow_y_scroll()
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                if this.hovered_node.is_some() {
                    this.hovered_node = None;
                    cx.notify();
                }
            }))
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
                        let diag_root = drv.root.clone();
                        let is_active_drive = self.tree.as_ref().is_some_and(|t| {
                            t.root_path
                                .to_string_lossy()
                                .trim_end_matches(['\\', '/'])
                                .eq_ignore_ascii_case(
                                    drv.root.to_string_lossy().trim_end_matches(['\\', '/']),
                                )
                        });
                        let title = if drv.label.is_empty() {
                            format!("本地磁盘 ({}:)", drv.letter)
                        } else {
                            format!("{} ({}:)", drv.label, drv.letter)
                        };
                        div()
                            .id(SharedString::from(format!("drive-{i}")))
                            .p(px(9.0))
                            .rounded(px(10.0))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(if is_active_drive {
                                theme.accent
                            } else {
                                theme.border
                            })
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id(SharedString::from(format!("drive-scan-{i}")))
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.86))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pending_ai_diagnose_after_scan = false;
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
                                                    .w(px(bar_full_w * used_ratio))
                                                    .rounded(px(999.0))
                                                    .bg(bar_color),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_secondary)
                                            .child(format!(
                                                "可用 {} / {}",
                                                format_bytes(drv.avail),
                                                format_bytes(drv.total)
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("drive-diag-{i}")))
                                            .px(px(6.0))
                                            .py(px(2.0))
                                            .rounded(px(6.0))
                                            .bg(theme.accent_soft)
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.accent)
                                            .cursor_pointer()
                                            .hover(|s| s.opacity(0.8))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.diagnose_drive(diag_root.clone());
                                                cx.notify();
                                            }))
                                            .child("AI 诊断"),
                                    ),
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

    pub(crate) fn render_filter_strip(
        &self,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused = self.active_field == ActiveField::Filter;
        let display_query = if self.filter_input.is_empty() {
            "筛选语法，如 >100mb;*.dmp;added<7d（点击输入后回车）".to_string()
        } else if focused {
            format!("{}|", self.filter_input)
        } else {
            self.filter_input.clone()
        };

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
                    .id("filter-box")
                    .w(px(270.0))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(999.0))
                    .bg(theme.card_muted)
                    .border_1()
                    .border_color(if focused { theme.accent } else { theme.border })
                    .text_xs()
                    .text_color(if self.filter_input.is_empty() {
                        theme.text_tertiary
                    } else {
                        theme.text
                    })
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.focus_field(ActiveField::Filter, window, cx);
                    }))
                    .child(display_query),
            )
            .child(
                div()
                    .id("filter-all")
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded(px(999.0))
                    .bg(if self.filter_idx.is_none() && self.filter_input.is_empty() {
                        theme.accent
                    } else {
                        theme.card_muted
                    })
                    .text_xs()
                    .text_color(if self.filter_idx.is_none() && self.filter_input.is_empty() {
                        gpui::rgb(0xffffff)
                    } else {
                        theme.text_secondary
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.filter_idx = None;
                        this.filter_input.clear();
                        this.recompute_values();
                        cx.notify();
                    }))
                    .child("全部"),
            )
            .children(PRESET_FILTERS.iter().take(5).enumerate().map(|(idx, preset)| {
                let active = self.filter_idx == Some(idx) && self.filter_input.is_empty();
                div()
                    .id(SharedString::from(format!("preset-{idx}")))
                    .px(px(9.0))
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
                        this.filter_input.clear();
                        this.filter_idx = Some(idx);
                        this.recompute_values();
                        cx.notify();
                    }))
                    .child(preset.label)
            }))
    }

    pub(crate) fn render_settings_banner(
        &self,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let masked_key = if self.api_key_draft.is_empty() {
            "点击粘贴 API Key（Ctrl+V，本地 DPAPI 加密保存）".to_string()
        } else {
            let n = self.api_key_draft.chars().count();
            let tail: String = self
                .api_key_draft
                .chars()
                .skip(n.saturating_sub(4))
                .collect();
            let cursor = if self.active_field == ActiveField::ApiKey {
                "|"
            } else {
                ""
            };
            format!("••••••••{tail}{cursor}")
        };

        let field_box = |id: &'static str,
                         label: &'static str,
                         val: String,
                         active: bool,
                         target: ActiveField,
                         cx: &mut Context<Self>| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_tertiary)
                        .child(label),
                )
                .child(
                    div()
                        .id(id)
                        .px(px(9.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(if active { theme.accent } else { theme.border_strong })
                        .text_xs()
                        .text_color(theme.text)
                        .overflow_hidden()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.focus_field(target, window, cx);
                        }))
                        .child(val),
                )
        };

        let base_val = if self.active_field == ActiveField::BaseUrl {
            format!("{}|", self.base_url_draft)
        } else {
            self.base_url_draft.clone()
        };
        let model_val = if self.active_field == ActiveField::Model {
            format!("{}|", self.model_draft)
        } else if self.model_draft.is_empty() {
            "点击输入或展开列表选择".to_string()
        } else {
            self.model_draft.clone()
        };
        let budget_val = if self.active_field == ActiveField::Budget {
            format!("{}|", self.budget_draft)
        } else if self.budget_draft == "0" || self.budget_draft.is_empty() {
            "0（无限）".to_string()
        } else {
            self.budget_draft.clone()
        };

        div()
            .w_full()
            .p(px(12.0))
            .bg(theme.sidebar_bg)
            .border_b_1()
            .border_color(theme.border_strong)
            .flex()
            .flex_col()
            .gap(px(9.0))
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                if this.hovered_node.is_some() {
                    this.hovered_node = None;
                    cx.notify();
                }
            }))
            .child(
                // Auto-discovered local AI configs bar (Powertools / Claude Code / Codex / OpenCode / Env)
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.accent)
                                    .child(format!(
                                        "本机已发现 ({})：",
                                        self.discovered_providers.len()
                                    )),
                            )
                            .when(self.discovered_providers.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.text_tertiary)
                                        .child("未检测到 Powertools / Claude Code / Codex / 环境变量配置"),
                                )
                            })
                            .children(self.discovered_providers.iter().take(6).enumerate().map(
                                |(idx, item)| {
                                    let active = self.active_discovered_label.as_deref()
                                        == Some(item.source_label.as_str());
                                    div()
                                        .id(SharedString::from(format!("disc-{idx}")))
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(999.0))
                                        .bg(if active {
                                            theme.success_soft
                                        } else {
                                            theme.card_bg
                                        })
                                        .border_1()
                                        .border_color(if active {
                                            theme.success
                                        } else {
                                            theme.border
                                        })
                                        .text_xs()
                                        .text_color(if active {
                                            theme.success
                                        } else {
                                            theme.text
                                        })
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.8))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.apply_discovered_provider(idx);
                                            cx.notify();
                                        }))
                                        .child(format!(
                                            "{} ({})",
                                            item.source_label, item.config.model
                                        ))
                                },
                            )),
                    )
                    .child(
                        div()
                            .id("rescan-local-ai")
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_strong)
                            .text_xs()
                            .text_color(theme.text)
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.78))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_discovered_providers();
                                cx.notify();
                            }))
                            .child("重扫本机配置"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child("供应商预设："),
                            )
                            .children(PROVIDER_PRESETS.iter().enumerate().map(|(idx, p)| {
                                let active = self.active_discovered_label.is_none()
                                    && self.persisted.active_preset_idx == idx;
                                div()
                                    .id(SharedString::from(format!("prov-{idx}")))
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(999.0))
                                    .bg(if active {
                                        theme.accent
                                    } else {
                                        theme.card_bg
                                    })
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_xs()
                                    .text_color(if active {
                                        gpui::rgb(0xffffff)
                                    } else {
                                        theme.text_secondary
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.82))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_provider_preset(idx);
                                        cx.notify();
                                    }))
                                    .child(p.name)
                            })),
                    )
                    .child(
                        div()
                            .id("close-settings")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(7.0))
                            .bg(theme.card_muted)
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.8))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_settings = false;
                                this.show_model_picker = false;
                                this.active_field = ActiveField::None;
                                cx.notify();
                            }))
                            .child("收起"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(field_box(
                        "input-baseurl",
                        "Base URL",
                        base_val,
                        self.active_field == ActiveField::BaseUrl,
                        ActiveField::BaseUrl,
                        cx,
                    ))
                    .child(field_box(
                        "input-apikey",
                        "API Key（DPAPI 加密）",
                        masked_key,
                        self.active_field == ActiveField::ApiKey,
                        ActiveField::ApiKey,
                        cx,
                    ))
                    .child(
                        // Model selector + inline editable field + dropdown toggle + fetch remote list
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_tertiary)
                                            .child("Model（可选列表或手输）"),
                                    )
                                    .child(
                                        div()
                                            .id("btn-fetch-models")
                                            .text_xs()
                                            .text_color(theme.accent)
                                            .cursor_pointer()
                                            .hover(|s| s.opacity(0.75))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.trigger_fetch_models();
                                                cx.notify();
                                            }))
                                            .child(if self.ai_busy { "拉取中..." } else { "拉取列表 ↻" }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .id("input-model")
                                            .flex_1()
                                            .px(px(9.0))
                                            .py(px(5.0))
                                            .rounded(px(8.0))
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(if self.active_field == ActiveField::Model {
                                                theme.accent
                                            } else {
                                                theme.border_strong
                                            })
                                            .text_xs()
                                            .text_color(theme.text)
                                            .overflow_hidden()
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.focus_field(ActiveField::Model, window, cx);
                                            }))
                                            .child(model_val),
                                    )
                                    .child(
                                        div()
                                            .id("toggle-model-picker")
                                            .px(px(8.0))
                                            .py(px(5.0))
                                            .rounded(px(8.0))
                                            .bg(if self.show_model_picker {
                                                theme.accent_soft
                                            } else {
                                                theme.card_bg
                                            })
                                            .border_1()
                                            .border_color(if self.show_model_picker {
                                                theme.accent
                                            } else {
                                                theme.border_strong
                                            })
                                            .text_xs()
                                            .text_color(if self.show_model_picker {
                                                theme.accent
                                            } else {
                                                theme.text
                                            })
                                            .cursor_pointer()
                                            .hover(|s| s.opacity(0.8))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.show_model_picker = !this.show_model_picker;
                                                this.hovered_node = None;
                                                cx.notify();
                                            }))
                                            .child(if self.show_model_picker { "▴" } else { "▾" }),
                                    ),
                            ),
                    )
                    .child(field_box(
                        "input-budget",
                        "预算上限 (0=无限)",
                        budget_val,
                        self.active_field == ActiveField::Budget,
                        ActiveField::Budget,
                        cx,
                    )),
            )
            .when(self.show_model_picker, |el| {
                let models = self.persisted.provider.available_models.clone();
                el.child(
                    div()
                        .p(px(8.0))
                        .rounded(px(10.0))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.border_strong)
                        .flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .children(models.into_iter().take(24).enumerate().map(|(i, m)| {
                            let active = self.model_draft == m;
                            let m_click = m.clone();
                            div()
                                .id(SharedString::from(format!("mdl-{i}")))
                                .px(px(9.0))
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
                                    theme.text
                                })
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.82))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_model(m_click.clone());
                                    cx.notify();
                                }))
                                .child(m)
                        })),
                )
            })
            .child(
                // Reasoning / Thinking Effort selector row
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child("思考强度："),
                            )
                            .child(
                                div()
                                    .p(px(2.0))
                                    .rounded(px(9.0))
                                    .bg(theme.card_muted)
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .children(ReasoningEffort::ALL.iter().copied().enumerate().map(
                                        |(i, effort)| {
                                            let active =
                                                self.persisted.provider.reasoning_effort == effort;
                                            div()
                                                .id(SharedString::from(format!("eff-{i}")))
                                                .px(px(9.0))
                                                .py(px(3.0))
                                                .rounded(px(7.0))
                                                .bg(if active {
                                                    theme.card_bg
                                                } else {
                                                    theme.card_muted
                                                })
                                                .text_xs()
                                                .font_weight(if active {
                                                    gpui::FontWeight::SEMIBOLD
                                                } else {
                                                    gpui::FontWeight::NORMAL
                                                })
                                                .text_color(if active {
                                                    theme.accent
                                                } else {
                                                    theme.text_secondary
                                                })
                                                .cursor_pointer()
                                                .hover(|s| s.opacity(0.8))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.select_reasoning_effort(effort);
                                                    cx.notify();
                                                }))
                                                .child(effort.label())
                                        },
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_tertiary)
                            .child("不支持思考参数的模型会自动降级重试"),
                    ),
            )
            .when_some(self.settings_feedback.as_ref(), |el, (is_err, msg)| {
                el.child(
                    div()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .bg(if *is_err {
                            theme.danger_soft
                        } else {
                            theme.success_soft
                        })
                        .text_xs()
                        .text_color(if *is_err {
                            theme.danger
                        } else {
                            theme.success
                        })
                        .child(msg.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_tertiary)
                            .child("提示：点击 ▾ 展开模型列表，或点「拉取列表」获取服务端模型；预算填 0 表示无限"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("btn-refresh-balance")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(8.0))
                                    .bg(theme.card_bg)
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .text_xs()
                                    .text_color(theme.text)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.78))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_provider_settings();
                                        this.trigger_balance_refresh();
                                        cx.notify();
                                    }))
                                    .child("查询实时余额"),
                            )
                            .child(
                                div()
                                    .id("btn-save-settings")
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(8.0))
                                    .bg(theme.accent)
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(gpui::rgb(0xffffff))
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.85))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_provider_settings();
                                        cx.notify();
                                    }))
                                    .child("保存配置"),
                            ),
                    ),
            )
    }

    pub(crate) fn render_main_stage(
        &self,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
                let parent_id = tree.nodes[self.view_root as usize].parent;
                let parent_name = if parent_id != space_core::model::NONE {
                    Some(tree.nodes[parent_id as usize].name.to_string())
                } else {
                    None
                };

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
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .p(px(10.0))
                    .bg(theme.window_bg)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .when_some(parent_name, |el, pname| {
                        // Requested feature: quick `..` bar inside Treemap to go up one level
                        el.child(
                            div()
                                .id("treemap-dotdot")
                                .w_full()
                                .px(px(12.0))
                                .py(px(6.0))
                                .rounded(px(9.0))
                                .bg(theme.card_muted)
                                .border_1()
                                .border_color(theme.border)
                                .flex()
                                .items_center()
                                .justify_between()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.navigate_up();
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .px(px(7.0))
                                                .py(px(1.0))
                                                .rounded(px(6.0))
                                                .bg(theme.accent_soft)
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme.accent)
                                                .child(".."),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme.text)
                                                .child(format!("返回上一级（{pname}）")),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.text_tertiary)
                                        .child("点击或按 Backspace 返回"),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("treemap-container")
                            .flex_1()
                            .min_h_0()
                            .size_full()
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
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                                this.handle_canvas_scroll(ev, cx);
                            }))
                            .child(canvas_el),
                    )
                    .into_any_element()
            }
            MainTab::Ranking => {
                let top_files = tree.top_largest_files(self.view_root, SizeMode::OnDisk, 20);
                let total = vals.size[self.view_root as usize].max(1);
                div()
                    .id("ranking-scroll")
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .p(px(16.0))
                    .bg(theme.window_bg)
                    .flex()
                    .flex_col()
                    .gap(px(7.0))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("当前范围最大单文件（Top 20，防止巨型转储/AI模型隐身）"),
                    )
                    .children(top_files.into_iter().enumerate().map(|(idx, (id, bytes))| {
                        let path = tree.path_of(id);
                        let pct = (bytes as f64 / total as f64) * 100.0;
                        let rule = classify_path(&path);
                        let badge = rule.as_ref().map(|r| (r.tier, r.title));
                        div()
                            .id(SharedString::from(format!("rank-{idx}-{id}")))
                            .px(px(12.0))
                            .py(px(7.0))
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
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    this.open_context_menu(
                                        id,
                                        f32::from(ev.position.x),
                                        f32::from(ev.position.y),
                                    );
                                    cx.notify();
                                }),
                            )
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
                                let (bg, fg) = tier_colors(theme, tier);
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
            MainTab::Changes => {
                div()
                    .id("changes-scroll")
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .p(px(16.0))
                    .bg(theme.window_bg)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(match self.prev_snapshot_time {
                                Some(_) => "相对上次扫描的目录空间变化（按增长量排序）",
                                None => "历史增量对比（首次扫描已自动建立基准快照，下次重扫即可查看变化）",
                            }),
                    )
                    .when(self.changes.is_empty(), |el| {
                        el.child(
                            div()
                                .p(px(16.0))
                                .rounded(px(10.0))
                                .bg(theme.card_muted)
                                .text_xs()
                                .text_color(theme.text_secondary)
                                .child("暂无明显目录变化（变化阈值 >= 64 KB）。再次扫描同一磁盘或目录即可追踪暴涨目录，AI 全盘诊断也会自动读取该增量。"),
                        )
                    })
                    .children(self.changes.iter().take(18).enumerate().map(|(idx, ch)| {
                        let growing = ch.delta_bytes > 0;
                        let delta_str = if growing {
                            format!("+{}", format_bytes(ch.delta_bytes as u64))
                        } else {
                            format!("-{}", format_bytes(ch.delta_bytes.unsigned_abs()))
                        };
                        let node_opt = ch.node_id;
                        div()
                            .id(SharedString::from(format!("chg-{idx}")))
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(10.0))
                            .bg(theme.card_muted)
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(nid) = node_opt {
                                    this.navigate_to(nid);
                                    this.tab = MainTab::Treemap;
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text)
                                    .child(ch.rel_path.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_tertiary)
                                            .child(format!("现占 {}", format_bytes(ch.now_bytes))),
                                    )
                                    .child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(2.0))
                                            .rounded(px(999.0))
                                            .bg(if growing {
                                                theme.danger_soft
                                            } else {
                                                theme.success_soft
                                            })
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(if growing {
                                                theme.danger
                                            } else {
                                                theme.success
                                            })
                                            .child(delta_str),
                                    ),
                            )
                    }))
                    .into_any_element()
            }
            MainTab::Dupes => {
                let busy_line = self.active_dupes.as_ref().map(|d| {
                    format!(
                        "查重中：{} / {} 文件（已读 {}）",
                        d.progress.files_done.load(Relaxed),
                        d.progress.files_total.load(Relaxed),
                        format_bytes(d.progress.bytes_done.load(Relaxed))
                    )
                });
                div()
                    .id("dupes-scroll")
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .p(px(16.0))
                    .bg(theme.window_bg)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child("重复文件查找（三阶段 XXH3 低 I/O）"),
                                    )
                                    .children(DUP_MIN_PRESETS.iter().enumerate().map(|(i, &(_, lbl))| {
                                        let active = self.dup_min_idx == i;
                                        div()
                                            .id(SharedString::from(format!("dup-min-{i}")))
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(px(999.0))
                                            .bg(if active {
                                                theme.accent_soft
                                            } else {
                                                theme.card_muted
                                            })
                                            .text_xs()
                                            .text_color(if active {
                                                theme.accent
                                            } else {
                                                theme.text_secondary
                                            })
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.dup_min_idx = i;
                                                cx.notify();
                                            }))
                                            .child(lbl)
                                    })),
                            )
                            .child(
                                div()
                                    .id("start-dupes-btn")
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(8.0))
                                    .bg(theme.accent)
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(gpui::rgb(0xffffff))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_dupes_scan();
                                        cx.notify();
                                    }))
                                    .child(if self.active_dupes.is_some() {
                                        "查重中..."
                                    } else {
                                        "开始查重"
                                    }),
                            ),
                    )
                    .when_some(busy_line, |el, msg| {
                        el.child(
                            div()
                                .p(px(10.0))
                                .rounded(px(8.0))
                                .bg(theme.accent_soft)
                                .text_xs()
                                .text_color(theme.accent)
                                .child(msg),
                        )
                    })
                    .children(self.dup_groups.iter().take(12).enumerate().map(|(idx, grp)| {
                        let first_path = grp
                            .nodes
                            .first()
                            .map(|&n| tree.path_of(n))
                            .unwrap_or_default();
                        let second_path = grp
                            .nodes
                            .get(1)
                            .map(|&n| tree.path_of(n))
                            .unwrap_or_default();
                        let open_p = first_path.clone();
                        div()
                            .id(SharedString::from(format!("dupg-{idx}")))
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
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(format!(
                                                "{} 份相同文件 · 单份 {} · 浪费 {}",
                                                grp.nodes.len(),
                                                format_bytes(grp.size),
                                                format_bytes(grp.wasted_bytes())
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("dup-open-{idx}")))
                                            .px(px(8.0))
                                            .py(px(2.0))
                                            .rounded(px(6.0))
                                            .bg(theme.card_bg)
                                            .text_xs()
                                            .text_color(theme.accent)
                                            .cursor_pointer()
                                            .on_click(move |_, _, _| {
                                                let _ = open_in_explorer(&open_p);
                                            })
                                            .child("定位副本"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(first_path.to_string_lossy().into_owned()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_tertiary)
                                    .child(second_path.to_string_lossy().into_owned()),
                            )
                    }))
                    .into_any_element()
            }
            MainTab::Cleanup => self.render_cleanup_tab(theme, cx).into_any_element(),
        }
    }

    fn render_cleanup_tab(
        &self,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let protected = self
            .quick_report
            .as_ref()
            .map(|r| r.protected_redline_count)
            .unwrap_or(0)
            + self.ai_blocked_redlines;
        let selected_count = self.cleanup_items.iter().filter(|i| i.selected).count();
        let selected_bytes: u64 = self
            .cleanup_items
            .iter()
            .filter(|i| i.selected)
            .map(|i| i.bytes)
            .sum();

        div()
            .id("cleanup-scroll")
            .flex_1()
            .min_h_0()
            .size_full()
            .p(px(14.0))
            .bg(theme.window_bg)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .overflow_y_scroll()
            .child(
                // Top bar: summary + redline badge + select helpers + execute
                div()
                    .p(px(10.0))
                    .rounded(px(12.0))
                    .bg(theme.card_muted)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(format!(
                                        "候选 {} 项 · 已选 {} 项（约 {}）",
                                        self.cleanup_items.len(),
                                        selected_count,
                                        format_bytes(selected_bytes)
                                    )),
                            )
                            .child(
                                div()
                                    .px(px(8.0))
                                    .py(px(2.0))
                                    .rounded(px(999.0))
                                    .bg(theme.danger_soft)
                                    .text_xs()
                                    .text_color(theme.danger)
                                    .child(format!("红线保护 {protected} 处")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("select-tier0")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(7.0))
                                    .bg(theme.card_bg)
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        for item in &mut this.cleanup_items {
                                            item.selected = item.tier == RiskTier::Tier0Safe;
                                        }
                                        this.confirm_armed = false;
                                        cx.notify();
                                    }))
                                    .child("仅选 Tier0"),
                            )
                            .child(
                                div()
                                    .id("exec-cleanup")
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(8.0))
                                    .bg(if self.confirm_armed {
                                        theme.danger
                                    } else {
                                        theme.accent
                                    })
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(gpui::rgb(0xffffff))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.execute_selected_cleanup();
                                        cx.notify();
                                    }))
                                    .child(if self.cleanup_busy {
                                        "清理中..."
                                    } else if self.confirm_armed {
                                        "确认执行清理"
                                    } else {
                                        "执行已选清理"
                                    }),
                            ),
                    ),
            )
            .when(!self.running_blockers.is_empty(), |el| {
                el.child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(theme.warning_soft)
                        .text_xs()
                        .text_color(theme.warning)
                        .child(format!(
                            "运行中进程提醒（可能导致对应缓存清理不完整）：{}",
                            self.running_blockers.join("、")
                        )),
                )
            })
            .child(
                // Official whitelisted system commands strip
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_tertiary)
                            .child("官方安全命令："),
                    )
                    .children(
                        [
                            OfficialCmd::PipCachePurge,
                            OfficialCmd::NpmCacheClean,
                            OfficialCmd::DismComponentCleanup,
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, cmd)| {
                            div()
                                .id(SharedString::from(format!("offcmd-{i}")))
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(999.0))
                                .bg(theme.card_muted)
                                .border_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.text_secondary)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_single_official_cmd(cmd);
                                    cx.notify();
                                }))
                                .child(cmd.label())
                        }),
                    ),
            )
            .when_some(self.last_cleanup_report.as_ref(), |el, rep| {
                let summary = format!(
                    "最近清理结果：共 {} 项，实测释放 {}{}",
                    rep.outcomes.len(),
                    format_bytes(rep.total_freed_bytes),
                    rep.backup_id
                        .as_ref()
                        .map(|id| format!(" · 已生成备份 {id}"))
                        .unwrap_or_default()
                );
                el.child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(theme.success_soft)
                        .text_xs()
                        .text_color(theme.success)
                        .child(summary),
                )
            })
            .children(self.cleanup_items.iter().take(10).enumerate().map(|(idx, item)| {
                let (bg, fg) = tier_colors(theme, item.tier);
                let mode_text = match item.action {
                    CleanupActionKind::RecycleBin => "移入回收站",
                    CleanupActionKind::BackupAndClean => "跨盘备份后清理",
                    CleanupActionKind::Official(c) => c.label(),
                };
                div()
                    .id(SharedString::from(format!("clean-row-{idx}")))
                    .p(px(9.0))
                    .rounded(px(10.0))
                    .bg(theme.card_muted)
                    .border_1()
                    .border_color(if item.selected {
                        theme.accent
                    } else {
                        theme.border
                    })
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
                                    .gap(px(7.0))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("chk-{idx}")))
                                            .size(px(16.0))
                                            .rounded(px(4.0))
                                            .bg(if item.selected {
                                                theme.accent
                                            } else {
                                                theme.card_bg
                                            })
                                            .border_1()
                                            .border_color(theme.border_strong)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .text_color(gpui::rgb(0xffffff))
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(it) = this.cleanup_items.get_mut(idx) {
                                                    it.selected = !it.selected;
                                                    this.confirm_armed = false;
                                                    cx.notify();
                                                }
                                            }))
                                            .child(if item.selected { "✓" } else { "" }),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(999.0))
                                            .bg(bg)
                                            .text_xs()
                                            .text_color(fg)
                                            .child(item.source),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(item.title.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("act-{idx}")))
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(6.0))
                                            .bg(theme.card_bg)
                                            .text_xs()
                                            .text_color(theme.accent)
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(it) = this.cleanup_items.get_mut(idx) {
                                                    it.action = match it.action {
                                                        CleanupActionKind::RecycleBin => {
                                                            CleanupActionKind::BackupAndClean
                                                        }
                                                        _ => CleanupActionKind::RecycleBin,
                                                    };
                                                    cx.notify();
                                                }
                                            }))
                                            .child(mode_text),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(if item.bytes > 0 {
                                                format_bytes(item.bytes)
                                            } else {
                                                "AI 建议".into()
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_tertiary)
                            .child(item.path.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(item.side_effect.clone()),
                    )
            }))
            .when(!self.backups.is_empty(), |el| {
                el.child(
                    div()
                        .pt(px(6.0))
                        .border_t_1()
                        .border_color(theme.border)
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_tertiary)
                                .child("7 天观察期备份与一键回滚"),
                        )
                        .children(self.backups.iter().take(4).enumerate().map(|(i, bk)| {
                            div()
                                .px(px(10.0))
                                .py(px(6.0))
                                .rounded(px(8.0))
                                .bg(theme.card_muted)
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.text)
                                        .child(format!(
                                            "{} · {} 项 · {}",
                                            bk.id,
                                            bk.items.len(),
                                            format_bytes(bk.total_bytes)
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("bk-res-{i}")))
                                                .px(px(8.0))
                                                .py(px(2.0))
                                                .rounded(px(6.0))
                                                .bg(theme.accent_soft)
                                                .text_xs()
                                                .text_color(theme.accent)
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.restore_backup_at(i);
                                                    cx.notify();
                                                }))
                                                .child("一键回滚"),
                                        )
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("bk-del-{i}")))
                                                .px(px(8.0))
                                                .py(px(2.0))
                                                .rounded(px(6.0))
                                                .bg(theme.danger_soft)
                                                .text_xs()
                                                .text_color(theme.danger)
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.delete_backup_at(i);
                                                    cx.notify();
                                                }))
                                                .child("删除备份"),
                                        ),
                                )
                        })),
                )
            })
    }

    pub(crate) fn render_inspector(
        &self,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
                .gap(px(7.0))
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
                    let (bg, fg) = tier_colors(theme, r.tier);
                    el.child(
                        div()
                            .p(px(8.0))
                            .rounded(px(8.0))
                            .bg(bg)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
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
                    let prop_path = open_path.clone();
                    el.child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("ask-ai-node")
                                    .flex_1()
                                    .py(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(theme.accent_soft)
                                    .flex()
                                    .justify_center()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.accent)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.8))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_ai_ask_selected();
                                        cx.notify();
                                    }))
                                    .child("问 AI"),
                            )
                            .child(
                                div()
                                    .id("open-explorer")
                                    .flex_1()
                                    .py(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(theme.card_muted)
                                    .flex()
                                    .justify_center()
                                    .text_xs()
                                    .text_color(theme.text)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.8))
                                    .on_click(move |_, _, _| {
                                        let _ = open_in_explorer(&open_path);
                                    })
                                    .child("打开目录"),
                            )
                            .child(
                                div()
                                    .id("open-props")
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(theme.card_muted)
                                    .flex()
                                    .justify_center()
                                    .text_xs()
                                    .text_color(theme.text)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.8))
                                    .on_click(move |_, _, _| {
                                        let _ = show_file_properties(&prop_path);
                                    })
                                    .child("属性"),
                            ),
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

        let quota_bar_w = (self.inspector_width - 52.0).max(80.0);

        div()
            .w(px(self.inspector_width))
            .h_full()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .bg(theme.sidebar_bg)
            .overflow_hidden()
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
                                    .p(px(8.0))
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
                                    .p(px(8.0))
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
                                    .w(px(quota_bar_w * ratio))
                                    .rounded(px(999.0))
                                    .bg(health),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(theme.text_tertiary)
                            .child(format!(
                                "{} · {} · 思考:{}",
                                self.persisted.provider.name,
                                self.persisted.provider.model,
                                self.persisted.provider.reasoning_effort.label()
                            ))
                            .child(format!("摘要约 {} tok", self.ai_preview_tokens.unwrap_or(0))),
                    )
                    .child({
                        let is_sub_dir = self
                            .tree
                            .as_ref()
                            .map(|t| self.view_root != t.root)
                            .unwrap_or(false);
                        let scope_label = self.current_diagnose_scope_label();
                        let primary_btn_text = if self.ai_busy {
                            "AI 分析中...".to_string()
                        } else if is_sub_dir {
                            format!("AI 诊断目录「{scope_label}」")
                        } else {
                            format!("AI 诊断 {scope_label}")
                        };
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("ai-diagnose-btn")
                                    .flex_1()
                                    .py(px(7.0))
                                    .px(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(theme.accent)
                                    .flex()
                                    .justify_center()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(gpui::rgb(0xffffff))
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.88))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_ai_disk_diagnosis();
                                        cx.notify();
                                    }))
                                    .child(primary_btn_text),
                            )
                            .when(is_sub_dir, |el| {
                                el.child(
                                    div()
                                        .id("ai-diagnose-root-btn")
                                        .px(px(8.0))
                                        .py(px(7.0))
                                        .rounded(px(8.0))
                                        .bg(theme.accent_soft)
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.accent)
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.84))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.trigger_ai_whole_drive_diagnosis();
                                            cx.notify();
                                        }))
                                        .child("整盘"),
                                )
                            })
                            .child(
                                div()
                                    .id("quota-refresh-btn")
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(8.0))
                                    .bg(theme.card_muted)
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.84))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_balance_refresh();
                                        cx.notify();
                                    }))
                                    .child("刷新余额"),
                            )
                    }),
            )
            .child(selected_card)
            .when(self.ai_progress.is_some() || self.ai_reply_text.is_some(), |el| {
                let progress_card = self.ai_progress.as_ref().map(|p| {
                    let secs = p.started.elapsed().as_secs_f32();
                    let dots = match ((secs * 2.5) as usize) % 3 {
                        0 => "●",
                        1 => "●●",
                        _ => "●●●",
                    };
                    div()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(9.0))
                        .bg(theme.accent_soft)
                        .border_1()
                        .border_color(theme.accent)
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
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.accent)
                                        .child(format!("{}  {dots}", p.title)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.accent)
                                        .child(format!("{secs:.1}s")),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.text_secondary)
                                .child(p.detail.clone()),
                        )
                });

                el.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .p(px(10.0))
                        .rounded(px(12.0))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.border)
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.accent)
                                        .child("AI 分析结果"),
                                )
                                .when_some(self.ai_last_meta.as_ref(), |h, meta| {
                                    h.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_tertiary)
                                            .child(meta.clone()),
                                    )
                                }),
                        )
                        .when_some(progress_card, |c, pc| c.child(pc))
                        .when_some(self.ai_reply_text.as_ref(), |c, reply| {
                            let md_width = (self.inspector_width - 48.0).max(160.0);
                            let node_target_bar = self.ai_node_target.as_ref().map(|t| {
                                let open_p = t.path.clone();
                                let redline = check_hard_redline(&t.path);
                                div()
                                    .mt(px(8.0))
                                    .p(px(8.0))
                                    .rounded(px(9.0))
                                    .bg(theme.card_muted)
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(format!("快捷操作：{}", t.name)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .id("ai-node-open")
                                                    .px(px(8.0))
                                                    .py(px(4.0))
                                                    .rounded(px(7.0))
                                                    .bg(theme.card_bg)
                                                    .border_1()
                                                    .border_color(theme.border)
                                                    .text_xs()
                                                    .text_color(theme.text)
                                                    .cursor_pointer()
                                                    .hover(|s| s.opacity(0.84))
                                                    .on_click(move |_, _, _| {
                                                        let _ = open_in_explorer(&open_p);
                                                    })
                                                    .child("打开目录"),
                                            )
                                            .child(if let Some(reason) = redline {
                                                div()
                                                    .flex_1()
                                                    .px(px(8.0))
                                                    .py(px(4.0))
                                                    .rounded(px(7.0))
                                                    .bg(theme.danger_soft)
                                                    .text_xs()
                                                    .text_color(theme.danger)
                                                    .child(format!("红线不可删（{reason}）"))
                                                    .into_any_element()
                                            } else if t.deleted {
                                                div()
                                                    .flex_1()
                                                    .px(px(8.0))
                                                    .py(px(4.0))
                                                    .rounded(px(7.0))
                                                    .bg(theme.success_soft)
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(theme.success)
                                                    .child("✓ 已移入回收站")
                                                    .into_any_element()
                                            } else {
                                                div()
                                                    .id("ai-node-delete")
                                                    .flex_1()
                                                    .px(px(8.0))
                                                    .py(px(4.0))
                                                    .rounded(px(7.0))
                                                    .bg(if t.armed {
                                                        theme.danger
                                                    } else {
                                                        theme.danger_soft
                                                    })
                                                    .flex()
                                                    .justify_center()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(if t.armed {
                                                        gpui::rgb(0xffffff)
                                                    } else {
                                                        theme.danger
                                                    })
                                                    .cursor_pointer()
                                                    .hover(|s| s.opacity(0.84))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.ai_quick_delete_node_target();
                                                        cx.notify();
                                                    }))
                                                    .child(if t.armed {
                                                        "再次点击确认移入回收站"
                                                    } else {
                                                        "快捷删除（回收站）"
                                                    })
                                                    .into_any_element()
                                            }),
                                    )
                            });

                            let quick_list = (!self.ai_quick_items.is_empty()).then(|| {
                                div()
                                    .mt(px(8.0))
                                    .pt(px(8.0))
                                    .border_t_1()
                                    .border_color(theme.border_strong)
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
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
                                                    .child(format!(
                                                        "AI 建议快捷清理（{} 项）",
                                                        self.ai_quick_items.len()
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .id("ai-goto-cleanup")
                                                    .text_xs()
                                                    .text_color(theme.accent)
                                                    .cursor_pointer()
                                                    .hover(|s| s.opacity(0.8))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.tab = MainTab::Cleanup;
                                                        cx.notify();
                                                    }))
                                                    .child("批量管理 →"),
                                            ),
                                    )
                                    .children(self.ai_quick_items.iter().enumerate().map(
                                        |(idx, item)| {
                                            let (tbg, tfg) = tier_colors(theme, item.tier);
                                            let open_p = PathBuf::from(&item.path);
                                            let redline = check_hard_redline(&open_p);
                                            let tier_tag = match item.tier {
                                                RiskTier::Tier0Safe => "Tier0",
                                                RiskTier::Tier1Caution => "Tier1",
                                                RiskTier::Tier2Confirm => "Tier2",
                                                RiskTier::Redline => "红线",
                                            };
                                            let btn_label = match item.action {
                                                CleanupActionKind::Official(cmd) => {
                                                    if item.armed {
                                                        "再次点击确认执行"
                                                    } else {
                                                        cmd.label()
                                                    }
                                                }
                                                _ => {
                                                    if item.armed {
                                                        "再次点击确认删除"
                                                    } else {
                                                        "快捷删除（回收站）"
                                                    }
                                                }
                                            };
                                            div()
                                                .p(px(7.0))
                                                .rounded(px(8.0))
                                                .bg(theme.card_muted)
                                                .border_1()
                                                .border_color(if item.armed {
                                                    theme.danger
                                                } else {
                                                    theme.border
                                                })
                                                .flex()
                                                .flex_col()
                                                .gap(px(4.0))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(5.0))
                                                        .child(
                                                            div()
                                                                .px(px(5.0))
                                                                .py(px(1.0))
                                                                .rounded(px(999.0))
                                                                .bg(tbg)
                                                                .text_xs()
                                                                .text_color(tfg)
                                                                .child(tier_tag),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .text_xs()
                                                                .font_weight(
                                                                    gpui::FontWeight::SEMIBOLD,
                                                                )
                                                                .text_color(theme.text)
                                                                .child(item.title.clone()),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.text_tertiary)
                                                        .child(item.path.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.text_secondary)
                                                        .child(item.side_effect.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(5.0))
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "ai-q-open-{idx}"
                                                                )))
                                                                .px(px(7.0))
                                                                .py(px(3.0))
                                                                .rounded(px(6.0))
                                                                .bg(theme.card_bg)
                                                                .border_1()
                                                                .border_color(theme.border)
                                                                .text_xs()
                                                                .text_color(theme.text_secondary)
                                                                .cursor_pointer()
                                                                .hover(|s| s.opacity(0.84))
                                                                .on_click(move |_, _, _| {
                                                                    let _ =
                                                                        open_in_explorer(&open_p);
                                                                })
                                                                .child("定位"),
                                                        )
                                                        .child(if redline.is_some() {
                                                            div()
                                                                .flex_1()
                                                                .px(px(7.0))
                                                                .py(px(3.0))
                                                                .rounded(px(6.0))
                                                                .bg(theme.danger_soft)
                                                                .text_xs()
                                                                .text_color(theme.danger)
                                                                .child("红线保护不可删")
                                                                .into_any_element()
                                                        } else if item.deleted {
                                                            div()
                                                                .flex_1()
                                                                .px(px(7.0))
                                                                .py(px(3.0))
                                                                .rounded(px(6.0))
                                                                .bg(theme.success_soft)
                                                                .text_xs()
                                                                .font_weight(
                                                                    gpui::FontWeight::SEMIBOLD,
                                                                )
                                                                .text_color(theme.success)
                                                                .child("✓ 已处理")
                                                                .into_any_element()
                                                        } else {
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "ai-q-del-{idx}"
                                                                )))
                                                                .flex_1()
                                                                .px(px(7.0))
                                                                .py(px(3.0))
                                                                .rounded(px(6.0))
                                                                .bg(if item.armed {
                                                                    theme.danger
                                                                } else {
                                                                    theme.danger_soft
                                                                })
                                                                .flex()
                                                                .justify_center()
                                                                .text_xs()
                                                                .font_weight(
                                                                    gpui::FontWeight::SEMIBOLD,
                                                                )
                                                                .text_color(if item.armed {
                                                                    gpui::rgb(0xffffff)
                                                                } else {
                                                                    theme.danger
                                                                })
                                                                .cursor_pointer()
                                                                .hover(|s| s.opacity(0.84))
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.ai_quick_action_suggestion(idx);
                                                                        cx.notify();
                                                                    },
                                                                ))
                                                                .child(btn_label)
                                                                .into_any_element()
                                                        }),
                                                )
                                        },
                                    ))
                            });

                            c.child(
                                div()
                                    .id("ai-reply-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .pr(px(4.0))
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .child(render_markdown(reply, theme, md_width))
                                    .when_some(node_target_bar, |el, bar| el.child(bar))
                                    .when_some(quick_list, |el, ql| el.child(ql)),
                            )
                        }),
                )
            })
    }

    pub(crate) fn render_status_bar(&self, theme: AppleTheme) -> impl IntoElement {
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
                .unwrap_or_else(|| "双击进入目录 · 点击 .. 或 Backspace 返回上一级 · 右键定位".into())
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
                    .child(if self.last_used_mft {
                        "MFT 极速模式 · 双击进入 · 右键菜单（打开/属性/删除）· 拖拽分隔条调宽"
                    } else {
                        "标准遍历 · 双击进入 · 右键菜单（打开/属性/删除）· 拖拽分隔条调宽"
                    }),
            )
    }

    pub(crate) fn render_context_menu(
        &self,
        menu: ContextMenuState,
        theme: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(tree) = &self.tree else {
            return div().into_any_element();
        };
        let node_id = menu.node_id;
        let node = &tree.nodes[node_id as usize];
        let is_dir = node.is_dir();
        let name = node.name.to_string();
        let path = tree.path_of(node_id);
        let redline = check_hard_redline(&path);
        let size_str = self
            .vals
            .as_ref()
            .map(|v| format_bytes(v.size[node_id as usize]))
            .unwrap_or_default();

        let menu_x = menu.x.clamp(8.0, 1020.0);
        let menu_y = menu.y.clamp(8.0, 520.0);

        div()
            .id("ctx-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_context_menu();
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.close_context_menu();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("ctx-card")
                    .absolute()
                    .left(px(menu_x))
                    .top(px(menu_y))
                    .w(px(224.0))
                    .p(px(6.0))
                    .rounded(px(12.0))
                    .bg(theme.card_bg)
                    .border_1()
                    .border_color(theme.border_strong)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(5.0))
                            .border_b_1()
                            .border_color(theme.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .overflow_hidden()
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_tertiary)
                                    .child(size_str),
                            ),
                    )
                    .when(is_dir, |el| {
                        el.child(
                            div()
                                .id("ctx-enter")
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(7.0))
                                .text_xs()
                                .text_color(theme.text)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.card_muted))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.close_context_menu();
                                    this.navigate_to(node_id);
                                    cx.notify();
                                }))
                                .child("进入目录"),
                        )
                    })
                    .child(
                        div()
                            .id("ctx-open-folder")
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(7.0))
                            .text_xs()
                            .text_color(theme.text)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.card_muted))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ctx_open_folder(node_id);
                                cx.notify();
                            }))
                            .child("打开所在目录"),
                    )
                    .when(!is_dir, |el| {
                        el.child(
                            div()
                                .id("ctx-open-file")
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(7.0))
                                .text_xs()
                                .text_color(theme.text)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.card_muted))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.ctx_open_file(node_id);
                                    cx.notify();
                                }))
                                .child("打开文件"),
                        )
                    })
                    .child(
                        div()
                            .id("ctx-properties")
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(7.0))
                            .text_xs()
                            .text_color(theme.text)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.card_muted))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ctx_show_properties(node_id);
                                cx.notify();
                            }))
                            .child("属性..."),
                    )
                    .child(
                        div()
                            .id("ctx-copy-path")
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(7.0))
                            .text_xs()
                            .text_color(theme.text)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.card_muted))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ctx_copy_path(node_id, cx);
                                cx.notify();
                            }))
                            .child("复制完整路径"),
                    )
                    .child(
                        div()
                            .id("ctx-ask-ai")
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(7.0))
                            .text_xs()
                            .text_color(theme.accent)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.accent_soft))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_context_menu();
                                this.selected_node = Some(node_id);
                                this.trigger_ai_ask_selected();
                                cx.notify();
                            }))
                            .child("问 AI 能不能删"),
                    )
                    .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(theme.border))
                    .child(if let Some(reason) = redline {
                        div()
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(7.0))
                            .bg(theme.danger_soft)
                            .text_xs()
                            .text_color(theme.danger)
                            .child(format!("红线保护不可删（{reason}）"))
                            .into_any_element()
                    } else {
                        div()
                            .id("ctx-delete")
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(7.0))
                            .bg(if menu.delete_armed {
                                theme.danger
                            } else {
                                theme.card_bg
                            })
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if menu.delete_armed {
                                gpui::rgb(0xffffff)
                            } else {
                                theme.danger
                            })
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.85))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ctx_safe_delete(node_id);
                                cx.notify();
                            }))
                            .child(if menu.delete_armed {
                                "再次点击确认移入回收站"
                            } else {
                                "删除（移入回收站）"
                            })
                            .into_any_element()
                    }),
            )
            .into_any_element()
    }
}

fn render_brand_logo() -> impl IntoElement {
    // Crisp 24x24 Apple Squircle Treemap logo matching spacecleaner.ico
    div()
        .size(px(24.0))
        .p(px(3.5))
        .rounded(px(6.5))
        .bg(gpui::rgb(0x0a84ff))
        .flex()
        .gap(px(2.0))
        .child(
            div()
                .w(px(8.5))
                .h_full()
                .rounded(px(2.5))
                .bg(gpui::rgba(0xffffffeb)),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .w_full()
                        .h(px(8.5))
                        .rounded(px(2.5))
                        .bg(gpui::rgba(0xffffffc4)),
                )
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .flex()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .rounded(px(2.0))
                                .bg(gpui::rgba(0xffffff8c)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .rounded(px(2.0))
                                .bg(gpui::rgb(0x34d36d)),
                        ),
                ),
        )
}

fn tier_colors(theme: AppleTheme, tier: RiskTier) -> (gpui::Rgba, gpui::Rgba) {
    match tier {
        RiskTier::Redline => (theme.danger_soft, theme.danger),
        RiskTier::Tier0Safe => (theme.success_soft, theme.success),
        RiskTier::Tier1Caution => (theme.warning_soft, theme.warning),
        RiskTier::Tier2Confirm => (theme.accent_soft, theme.accent),
    }
}
