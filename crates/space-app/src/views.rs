mod browser;
mod chrome;
mod cleanup;
mod diagnosis;
mod dialogue;
mod explorer;
mod icons;
mod impact;
mod insights;
mod inspector;
mod recycle;
mod settings;
mod trends;
use crate::app::{
    ActiveField, CleanupPage, Confirmation, ContextMenuState, DUP_MIN_PRESETS, DetailPreset,
    MainTab, SettingsTab, SpaceCleanerApp, SplitterKind,
};
use crate::markdown::render_markdown;
use crate::theme::{AppleTheme, ThemeMode};
use crate::treemap::{TreemapRenderProps, treemap_canvas};
use gpui::{
    AnyElement, Context, CursorStyle, Div, MouseButton, MouseDownEvent, MouseMoveEvent,
    ScrollEvent, SharedString, Stateful, div, prelude::*, px, relative,
};
use space_ai::cleaner::{CleanupActionKind, OfficialCmd};
use space_ai::provider::{PROVIDER_PRESETS, ProviderConfig, ReasoningEffort};
use space_ai::rules::{RiskTier, check_hard_redline, classify_path};
use space_core::filter::PRESET_FILTERS;
use space_core::model::{format_bytes, format_count, open_in_explorer};
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;

fn row() -> Div {
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .flex_wrap()
        .flex_shrink_0()
}
fn column() -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(8.))
        .flex_shrink_0()
}
fn card(t: AppleTheme) -> Div {
    column()
        .gap(px(t.spacing + 1.))
        .p(px(t.spacing + 5.))
        .rounded(px(11.))
        .bg(t.card_bg)
        .border_1()
        .border_color(t.border)
        .overflow_hidden()
}
fn group_list(t: AppleTheme) -> Div {
    column()
        .gap(px(0.))
        .rounded(px(11.))
        .bg(t.card_bg)
        .border_1()
        .border_color(t.border)
        .overflow_hidden()
}
fn section_title(text: impl Into<SharedString>, t: AppleTheme) -> Div {
    div()
        .px(px(4.))
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(t.text_tertiary)
        .min_w_0()
        .child(text.into())
}
fn heading(text: impl Into<SharedString>, t: AppleTheme) -> Div {
    div()
        .text_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(t.text)
        .min_w_0()
        .child(text.into())
}
fn note(text: impl Into<SharedString>, t: AppleTheme) -> Div {
    div()
        .min_w_0()
        .text_xs()
        .text_color(t.text_secondary)
        .child(text.into())
}
fn label(text: impl Into<SharedString>, t: AppleTheme) -> Div {
    note(text, t).truncate()
}
fn pill_shadow(t: AppleTheme) -> Vec<gpui::BoxShadow> {
    let drop_alpha = if t.mode == ThemeMode::Light {
        0.08
    } else {
        0.28
    };
    vec![
        gpui::BoxShadow::new(
            px(0.),
            px(1.),
            gpui::rgba(0x000000ff).opacity(drop_alpha).into(),
        )
        .blur_radius(px(2.5)),
        gpui::BoxShadow::new(px(0.), px(0.), t.border.into())
            .spread_radius(px(0.5))
            .inset(),
    ]
}
/// Secondary button: crisp neutral surface with distinct hover/press feedback.
fn btn(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    t: AppleTheme,
    cx: &mut Context<SpaceCleanerApp>,
    action: impl Fn(&mut SpaceCleanerApp, &mut Context<SpaceCleanerApp>) + 'static,
) -> Stateful<Div> {
    let dark = t.mode == ThemeMode::Dark;
    let hover_bg = t.text.opacity(if dark { 0.14 } else { 0.08 });
    let active_bg = t.text.opacity(if dark { 0.24 } else { 0.15 });
    let hover_border = t.border_strong;
    let active_border = t.accent.opacity(0.45);
    div()
        .id(id.into())
        .min_w_0()
        .max_w_full()
        .flex_shrink_0()
        .px(px(6. + t.spacing))
        .py(px(t.spacing))
        .rounded(px(999.))
        .bg(t.button_bg)
        .border_1()
        .border_color(t.border)
        .text_xs()
        .text_color(t.text)
        .truncate()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).border_color(hover_border))
        .active(move |s| s.bg(active_bg).border_color(active_border))
        .on_click(cx.listener(move |app, _, _, cx| {
            cx.stop_propagation();
            app.active_field = ActiveField::None;
            action(app, cx);
            cx.notify();
        }))
        .child(text.into())
}
/// Soft ice-tinted selected pill button: low-glare checkmark toggle with clear press feedback.
fn soft_selected_pill(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    t: AppleTheme,
    cx: &mut Context<SpaceCleanerApp>,
    action: impl Fn(&mut SpaceCleanerApp, &mut Context<SpaceCleanerApp>) + 'static,
) -> Stateful<Div> {
    let dark = t.mode == ThemeMode::Dark;
    let hover_bg = t.accent.opacity(if dark { 0.22 } else { 0.14 });
    let active_bg = t.accent.opacity(if dark { 0.30 } else { 0.22 });
    div()
        .id(id.into())
        .min_w_0()
        .max_w_full()
        .flex_shrink_0()
        .px(px(6. + t.spacing))
        .py(px(t.spacing))
        .rounded(px(999.))
        .bg(t.sel_pill_bg)
        .border_1()
        .border_color(t.sel_pill_border)
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(t.accent)
        .truncate()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).border_color(t.accent.opacity(0.45)))
        .active(move |s| s.bg(active_bg))
        .on_click(cx.listener(move |app, _, _, cx| {
            cx.stop_propagation();
            app.active_field = ActiveField::None;
            action(app, cx);
            cx.notify();
        }))
        .child(text.into())
}
/// Borderless transparent button for toolbar icons, nav arrows, breadcrumbs & sidebar rows.
fn ghost(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    t: AppleTheme,
    cx: &mut Context<SpaceCleanerApp>,
    action: impl Fn(&mut SpaceCleanerApp, &mut Context<SpaceCleanerApp>) + 'static,
) -> Stateful<Div> {
    let dark = t.mode == ThemeMode::Dark;
    let hover_bg = t.text.opacity(if dark { 0.10 } else { 0.065 });
    let active_bg = t.accent_soft;
    let hover_fg = t.text;
    div()
        .id(id.into())
        .min_w_0()
        .max_w_full()
        .flex_shrink_0()
        .px(px(4. + t.spacing))
        .py(px(t.spacing - 0.5))
        .rounded(px(7.))
        .bg(gpui::rgba(0))
        .text_xs()
        .text_color(t.text_secondary)
        .truncate()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .active(move |s| s.bg(active_bg).text_color(t.accent))
        .on_click(cx.listener(move |app, _, _, cx| {
            cx.stop_propagation();
            app.active_field = ActiveField::None;
            action(app, cx);
            cx.notify();
        }))
        .child(text.into())
}
/// Lightweight Apple Blue text link for navigation hints & prompt suggestions.
fn link_btn(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    t: AppleTheme,
    cx: &mut Context<SpaceCleanerApp>,
    action: impl Fn(&mut SpaceCleanerApp, &mut Context<SpaceCleanerApp>) + 'static,
) -> Stateful<Div> {
    let dark = t.mode == ThemeMode::Dark;
    let hover_bg = t.accent_soft;
    let active_bg = t.accent.opacity(if dark { 0.28 } else { 0.18 });
    div()
        .id(id.into())
        .min_w_0()
        .max_w_full()
        .flex_shrink_0()
        .px(px(4. + t.spacing))
        .py(px(t.spacing - 1.))
        .rounded(px(999.))
        .bg(gpui::rgba(0))
        .text_xs()
        .text_color(t.accent)
        .truncate()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(active_bg))
        .on_click(cx.listener(move |app, _, _, cx| {
            cx.stop_propagation();
            app.active_field = ActiveField::None;
            action(app, cx);
            cx.notify();
        }))
        .child(text.into())
}
/// Authentic Apple Segmented Control track.
fn seg_track(t: AppleTheme) -> Div {
    row()
        .flex_nowrap()
        .p(px(2.5))
        .gap(px(2.))
        .rounded(px(9.))
        .bg(t.card_muted)
}
/// Authentic Apple Segmented Control item: unselected is transparent until hovered/pressed.
fn seg_item(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    active: bool,
    t: AppleTheme,
    cx: &mut Context<SpaceCleanerApp>,
    action: impl Fn(&mut SpaceCleanerApp, &mut Context<SpaceCleanerApp>) + 'static,
) -> Stateful<Div> {
    let dark = t.mode == ThemeMode::Dark;
    let hover_bg = t.text.opacity(if dark { 0.08 } else { 0.05 });
    let press_bg = t.accent_soft;
    let hover_fg = t.text;
    div()
        .id(id.into())
        .min_w_0()
        .max_w_full()
        .flex_shrink_0()
        .px(px(5. + t.spacing))
        .py(px((t.spacing - 1.5).max(2.5)))
        .rounded(px(7.))
        .bg(if active { t.card_bg } else { gpui::rgba(0) })
        .when(active, |el| el.shadow(pill_shadow(t)))
        .text_xs()
        .font_weight(if active {
            gpui::FontWeight::SEMIBOLD
        } else {
            gpui::FontWeight::NORMAL
        })
        .text_color(if active { t.text } else { t.text_secondary })
        .truncate()
        .cursor_pointer()
        .hover(move |s| {
            if active {
                s.text_color(hover_fg)
            } else {
                s.bg(hover_bg).text_color(hover_fg)
            }
        })
        .active(move |s| {
            if active {
                s.opacity(0.86)
            } else {
                s.bg(press_bg).text_color(hover_fg)
            }
        })
        .on_click(cx.listener(move |app, _, _, cx| {
            cx.stop_propagation();
            app.active_field = ActiveField::None;
            action(app, cx);
            cx.notify();
        }))
        .child(text.into())
}
fn primary(b: Stateful<Div>, t: AppleTheme) -> Stateful<Div> {
    let dark = t.mode == ThemeMode::Dark;
    let hover_bg = if dark {
        gpui::rgb(0xe2e8f0)
    } else {
        gpui::rgb(0x1e293b)
    };
    let active_bg = if dark {
        gpui::rgb(0xcbd5e1)
    } else {
        gpui::rgb(0x334155)
    };
    b.rounded(px(999.))
        .bg(t.primary_bg)
        .border_color(gpui::rgba(0))
        .text_color(t.primary_fg)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .hover(move |s| s.bg(hover_bg).border_color(t.accent.opacity(0.35)))
        .active(move |s| s.bg(active_bg).border_color(t.accent))
}
fn status_dot(color: gpui::Rgba) -> Div {
    div()
        .w(px(6.))
        .h(px(6.))
        .flex_shrink_0()
        .rounded(px(1.5))
        .bg(color)
}
/// Subtle 2-row staggered pixel-dither strip along the top edge of category cards.
fn pixel_dither_strip(accent: bool, t: AppleTheme) -> Div {
    let dark = t.mode == ThemeMode::Dark;
    let ink = if accent {
        t.accent.opacity(if dark { 0.36 } else { 0.28 })
    } else {
        t.text.opacity(if dark { 0.14 } else { 0.10 })
    };
    let mut row_a = div().flex().gap(px(3.)).h(px(3.)).overflow_hidden();
    let mut row_b = div()
        .flex()
        .gap(px(3.))
        .pl(px(3.))
        .h(px(3.))
        .overflow_hidden();
    for _ in 0..48 {
        row_a = row_a.child(div().w(px(3.)).h(px(3.)).flex_shrink_0().bg(ink));
        row_b = row_b.child(div().w(px(3.)).h(px(3.)).flex_shrink_0().bg(ink));
    }
    div()
        .w_full()
        .h(px(6.))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(row_a)
        .child(row_b)
}
/// Signature Treemap-inspired pixel horizon strip along the bottom edge of featured hero cards.
fn pixel_horizon(t: AppleTheme) -> Div {
    let specs: &[(f32, f32, bool, f32)] = &[
        (20., 5., true, 0.85),
        (32., 8., false, 0.18),
        (14., 3., true, 0.45),
        (44., 7., true, 0.78),
        (22., 4., false, 0.14),
        (16., 6., true, 0.55),
    ];
    let mut bar = div()
        .w_full()
        .h(px(8.))
        .px(px(12.))
        .flex()
        .items_end()
        .gap(px(2.))
        .overflow_hidden();
    for &(w, h, use_accent, op) in specs {
        let color = if use_accent {
            t.accent.opacity(op)
        } else {
            t.text.opacity(op)
        };
        bar = bar.child(div().w(px(w)).h(px(h)).rounded_t(px(1.5)).bg(color));
    }
    bar = bar.child(div().flex_1());
    for &(w, h, use_accent, op) in &[
        (48., 6., true, 0.65),
        (18., 3., false, 0.20),
        (28., 5., true, 0.40),
    ] {
        let color = if use_accent {
            t.accent.opacity(op)
        } else {
            t.text.opacity(op)
        };
        bar = bar.child(div().w(px(w)).h(px(h)).rounded_t(px(1.5)).bg(color));
    }
    bar
}
fn scroll(id: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(12.))
        .overflow_y_scroll()
}
fn overlay() -> Div {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p(px(16.))
        .bg(gpui::rgba(0x12162655))
}
fn modal(t: AppleTheme) -> Div {
    card(t)
        .p(px(16.))
        .w_full()
        .max_w(px(630.))
        .max_h_full()
        .flex_shrink_1()
        .shadow_lg()
}
fn meter(ratio: f32, color: gpui::Rgba, t: AppleTheme) -> Div {
    div()
        .h(px(5.))
        .w_full()
        .rounded(px(5.))
        .overflow_hidden()
        .bg(t.card_muted)
        .child(
            div()
                .h_full()
                .w(relative(ratio.clamp(0., 1.)))
                .rounded(px(5.))
                .bg(color),
        )
}
fn risk(tier: RiskTier) -> &'static str {
    match tier {
        RiskTier::Tier0Safe => "低风险",
        RiskTier::Tier1Caution => "需注意",
        RiskTier::Tier2Confirm => "需谨慎",
        RiskTier::Redline => "受保护",
    }
}
fn badge(tier: RiskTier, t: AppleTheme) -> Div {
    let (bg, fg) = tier_colors(t, tier);
    label(risk(tier), t)
        .flex_shrink_0()
        .text_color(fg)
        .bg(bg)
        .rounded(px(5.))
        .px(px(6.))
        .py(px(2.))
}

struct FullText(SharedString, AppleTheme);
impl gpui::Render for FullText {
    fn render(&mut self, window: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        // GPUI measures tooltips as independent MinContent roots. Give both axes a definite size.
        let font_size = px(12.);
        let line_height = px(18.);
        let wrap = (window.viewport_size().width - px(36.)).clamp(px(1.), px(360.));
        let mut style = window.text_style();
        style.font_family = "Microsoft YaHei UI".into();
        let lines = window
            .text_system()
            .shape_text(
                self.0.clone(),
                font_size,
                &[style.to_run(self.0.len())],
                Some(wrap),
                None,
            )
            .unwrap_or_default();
        let mut width = px(0.);
        let mut rows = Vec::new();
        for line in &lines {
            width = width.max(line.width());
            let mut start = 0;
            for boundary in line.wrap_boundaries() {
                let end = line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index;
                if end > start {
                    rows.push(&line.text[start..end]);
                    start = end;
                }
            }
            rows.push(&line.text[start..]);
        }
        // Keep the drive and filename visible even for paths longer than six rows.
        if rows.len() > 6 {
            rows.splice(3..rows.len() - 2, ["…"]);
        }
        div()
            .w(width.ceil().min(wrap) + px(20.))
            .h(line_height * rows.len() + px(12.))
            .px(px(8.))
            .py(px(5.))
            .border_1()
            .border_color(self.1.border_strong)
            .rounded(px(7.))
            .bg(self.1.card_bg)
            .shadow_md()
            .overflow_hidden()
            .font_family(style.font_family)
            .text_size(font_size)
            .line_height(line_height)
            .text_color(self.1.text)
            .whitespace_nowrap()
            .child(rows.join("\n"))
    }
}
fn tooltip(
    text: String,
    t: AppleTheme,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView {
    move |_, cx| cx.new(|_| FullText(text.clone().into(), t)).into()
}

impl SpaceCleanerApp {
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
            .flex_shrink_0()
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
                    .bg(if dragging { theme.accent } else { theme.border }),
            )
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
