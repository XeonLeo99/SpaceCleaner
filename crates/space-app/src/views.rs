mod browser;
mod chrome;
mod cleanup;
mod diagnosis;
mod dialogue;
mod explorer;
mod impact;
mod insights;
mod inspector;
mod settings;
mod trends;
use crate::app::{
    ActiveField, CleanupPage, Confirmation, ContextMenuState, DUP_MIN_PRESETS, DetailPreset,
    MainTab, SpaceCleanerApp, SplitterKind,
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
        .p(px(t.spacing + 4.))
        .rounded(px(9.))
        .bg(t.card_bg)
        .border_1()
        .border_color(t.border)
        .overflow_hidden()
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
fn btn(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    t: AppleTheme,
    cx: &mut Context<SpaceCleanerApp>,
    action: impl Fn(&mut SpaceCleanerApp, &mut Context<SpaceCleanerApp>) + 'static,
) -> Stateful<Div> {
    // Inset shadows tint only the fill, preserving selected tabs, primary and destructive colors.
    let inset = |spread, color: gpui::Rgba| {
        gpui::BoxShadow::new(px(0.), px(0.), color.into())
            .spread_radius(px(spread))
            .inset()
    };
    let tint = |edge, fill| {
        vec![
            inset(1., t.text.opacity(edge)),
            inset(24., t.text.opacity(fill)),
        ]
    };
    div()
        .id(id.into())
        .min_w_0()
        .max_w_full()
        .flex_shrink_0()
        .px(px(3. + t.spacing))
        .py(px(t.spacing - 1.))
        .rounded(px(7.))
        .bg(t.button_bg)
        .shadow(vec![inset(1., t.border_strong)])
        .text_xs()
        .text_color(t.text)
        .truncate()
        .cursor_pointer()
        .hover(|s| s.shadow(tint(0.28, 0.06)))
        .active(|s| s.shadow(tint(0.4, 0.1)))
        .on_click(cx.listener(move |app, _, _, cx| {
            cx.stop_propagation();
            app.active_field = ActiveField::None;
            action(app, cx);
            cx.notify();
        }))
        .child(text.into())
}
fn primary(b: Stateful<Div>, t: AppleTheme) -> Stateful<Div> {
    b.bg(t.primary_bg)
        .text_color(gpui::rgb(0xffffff))
        .font_weight(gpui::FontWeight::SEMIBOLD)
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
