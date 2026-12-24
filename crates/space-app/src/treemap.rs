use crate::app::explorer::Paint;
use crate::theme::AppleTheme;
use gpui::{
    App, Bounds, FontWeight, Hsla, Pixels, SharedString, TextAlign, TextRun, Window, canvas, point,
    prelude::*, px, quad, size,
};
use space_core::layout::{ItemKind, LayoutItem, LayoutParams, RectF, compute_treemap};
use space_core::model::{Tree, Values, format_bytes};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LayoutCacheKey {
    pub root: u32,
    pub w: i32,
    pub h: i32,
    pub max_depth: u32,
    pub min_box_tenths: i32,
    pub vals_ver: u64,
    pub expanded_ver: u64,
}

#[derive(Default)]
pub struct TreemapState {
    pub key: Option<LayoutCacheKey>,
    pub items: Vec<LayoutItem>,
    pub origin_x: f32,
    pub origin_y: f32,
    labels: Vec<Label>,
    label_key: Option<(crate::theme::ThemeMode, f32, gpui::Font)>,
    pending: HashSet<u32>,
    risk_palette: Vec<gpui::Rgba>,
    protected: Vec<std::path::PathBuf>,
}

struct Label {
    line: gpui::ShapedLine,
    x: f32,
    y: f32,
}

pub struct TreemapRenderProps {
    pub paint: Paint,
    pub growth: Arc<std::collections::HashMap<u32, i64>>,
    pub collapsed: Arc<HashSet<u32>>,
    pub marked: HashSet<u32>,
    pub pending: HashSet<u32>,
    pub protected: Vec<std::path::PathBuf>,
    pub tree: Arc<Tree>,
    pub vals: Arc<Values>,
    pub view_root: u32,
    pub max_depth: u32,
    pub min_box: f32,
    pub vals_ver: u64,
    pub expanded: Arc<HashSet<u32>>,
    pub expanded_ver: u64,
    pub hovered: Option<u32>,
    pub selected: Option<u32>,
    pub theme: AppleTheme,
    pub state: Rc<RefCell<TreemapState>>,
}

pub fn treemap_canvas(props: TreemapRenderProps) -> impl IntoElement {
    let prepaint_state = props.state.clone();
    let prepaint_tree = props.tree.clone();
    let prepaint_vals = props.vals.clone();
    let prepaint_expanded = props.expanded.clone();
    let view_root = props.view_root;
    let max_depth = props.max_depth;
    let min_box = props.min_box;
    let vals_ver = props.vals_ver;
    let expanded_ver = props.expanded_ver;

    let paint_state = props.state.clone();
    let hovered = props.hovered;
    let selected = props.selected;
    let theme = props.theme;

    canvas(
        move |bounds: Bounds<Pixels>, window: &mut Window, _cx: &mut App| {
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();

            let key = LayoutCacheKey {
                root: view_root,
                w: w.round() as i32,
                h: h.round() as i32,
                max_depth,
                min_box_tenths: (min_box * 10.0).round() as i32,
                vals_ver,
                expanded_ver,
            };

            let mut st = prepaint_state.borrow_mut();
            st.origin_x = ox;
            st.origin_y = oy;
            if st.key != Some(key) {
                let params = LayoutParams {
                    collapsed: &props.collapsed,
                    max_depth,
                    expanded: &prepaint_expanded,
                    min_box,
                    header_h: 22.0,
                    pad: 3.0,
                    gap: 2.0,
                };
                st.items = compute_treemap(
                    &prepaint_tree,
                    &prepaint_vals,
                    view_root,
                    RectF::new(0.0, 0.0, w, h),
                    &params,
                );
                st.key = Some(key);
                st.label_key = None;
                st.risk_palette.clear();
            }
            // Moving the mouse or resizing a sibling pane without changing the
            // map geometry must not re-shape labels or repeat path matching.
            let label_key = (
                theme.mode,
                window.scale_factor(),
                window.text_style().font(),
            );
            if st.label_key.as_ref() != Some(&label_key) || st.pending != props.pending {
                st.labels = shape_labels(window, &st.items, &prepaint_tree, &props.pending, theme);
                st.pending.clone_from(&props.pending);
                if st.label_key.as_ref().is_none_or(|k| k.0 != theme.mode) {
                    st.risk_palette.clear();
                }
                st.label_key = Some(label_key);
            }
            if props.paint == Paint::Risk
                && (st.risk_palette.len() != st.items.len() || st.protected != props.protected)
            {
                use space_ai::rules::{RiskTier, classify_path};
                st.risk_palette = st
                    .items
                    .iter()
                    .map(|item| {
                        let path = prepaint_tree.path_of(item.node);
                        if space_ai::store::overlaps(&path, &props.protected) {
                            return theme.danger_soft;
                        }
                        match classify_path(&path).map(|r| r.tier) {
                            Some(RiskTier::Tier0Safe) => theme.success_soft,
                            Some(RiskTier::Redline) => theme.danger_soft,
                            Some(_) => theme.warning_soft,
                            None => theme.card_muted,
                        }
                    })
                    .collect();
                st.protected = props.protected;
            }
        },
        move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
            let st = paint_state.borrow();
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            for (index, item) in st.items.iter().enumerate() {
                if item.depth == 0 {
                    continue;
                }
                let r = item.rect;
                if r.w < 2.0 || r.h < 2.0 {
                    continue;
                }

                let item_bounds = Bounds {
                    origin: point(px(ox + r.x), px(oy + r.y)),
                    size: size(px(r.w), px(r.h)),
                };
                let fill_color = match props.paint {
                    Paint::Folders => theme.treemap_fill(item.kind, item.section, item.depth),
                    Paint::Growth => match props.growth.get(&item.node) {
                        Some(&n) if n > 0 => theme.warning_soft.into(),
                        Some(_) => theme.accent_soft.into(),
                        None => theme.card_muted.into(),
                    },
                    Paint::Kind => {
                        let name = props.tree.nodes[item.node as usize].lname();
                        let section = name.rsplit_once('.').map_or(0, |(_, ext)| {
                            ext.bytes()
                                .fold(0u16, |h, b| h.wrapping_mul(31).wrapping_add(b as u16))
                        });
                        theme.treemap_fill(item.kind, section, item.depth)
                    }
                    Paint::Risk => st.risk_palette[index].into(),
                };
                let pending = item.kind != ItemKind::Group && st.pending.contains(&item.node);
                let marked = item.kind != ItemKind::Group && props.marked.contains(&item.node);
                let border_color = if pending {
                    theme.success.into()
                } else if marked {
                    theme.accent.into()
                } else {
                    theme.treemap_border(item.kind)
                };
                let radius = if r.w >= 14.0 && r.h >= 14.0 {
                    px(5.0)
                } else {
                    px(2.0)
                };

                window.paint_quad(quad(
                    item_bounds,
                    radius,
                    fill_color,
                    px(if pending || marked { 2. } else { 1. }),
                    border_color,
                    Default::default(),
                ));
            }
            for label in &st.labels {
                let origin = point(px(ox + label.x), px(oy + label.y));
                let _ = label
                    .line
                    .paint(origin, px(16.), TextAlign::Left, None, window, cx);
            }

            // Overlay Apple Blue highlight border for hovered and selected child boxes (never root depth 0).
            for (target, border_w, alpha) in
                [(hovered, 1.5f32, 0.75f32), (selected, 2.2f32, 1.0f32)]
            {
                let Some(tid) = target else { continue };
                if let Some(it) = st.items.iter().rev().find(|it| {
                    it.depth > 0
                        && it.kind != ItemKind::Group
                        && (it.node == tid || it.chain_start == tid)
                }) {
                    let mut border: Hsla = theme.accent.into();
                    border.a = alpha;
                    let mut glow: Hsla = theme.accent.into();
                    glow.a = if alpha >= 1.0 { 0.10 } else { 0.06 };
                    let b = Bounds {
                        origin: point(px(ox + it.rect.x), px(oy + it.rect.y)),
                        size: size(px(it.rect.w), px(it.rect.h)),
                    };
                    window.paint_quad(quad(
                        b,
                        px(5.0),
                        glow,
                        px(border_w),
                        border,
                        Default::default(),
                    ));
                }
            }
        },
    )
    .size_full()
}

#[allow(clippy::too_many_arguments)]
fn shape_labels(
    window: &mut Window,
    items: &[LayoutItem],
    tree: &Tree,
    pending: &HashSet<u32>,
    theme: AppleTheme,
) -> Vec<Label> {
    let base = window.text_style().font();
    let mut bold = base.clone();
    bold.weight = FontWeight::SEMIBOLD;
    let mut labels = Vec::new();
    for item in items {
        let r = item.rect;
        let header = item.has_header && r.w >= 64. && r.h >= 24.;
        if item.depth == 0
            || (!header && (item.kind == ItemKind::DirOpen || r.w < 54. || r.h < 22.))
        {
            continue;
        }
        let mut text = if item.kind == ItemKind::Group {
            format!("+{} 项", item.count)
        } else {
            tree.chain_label(item.chain_start, item.node)
        };
        if item.kind != ItemKind::Group && pending.contains(&item.node) {
            text.insert_str(0, "✓ ");
        }
        if header && r.w >= 150. {
            text.push_str("  ");
            text.push_str(&format_bytes(item.value));
        }
        let line = shape_label(
            window,
            text,
            r.w - 12.,
            px(11.5),
            if header { bold.clone() } else { base.clone() },
            theme.treemap_label_color(item.kind),
        );
        labels.push(Label {
            line,
            x: r.x + 6.,
            y: r.y + if header { 3. } else { 4. },
        });
        if !header && r.h >= 38. && r.w >= 64. {
            let line = shape_label(
                window,
                format_bytes(item.value),
                r.w - 12.,
                px(10.5),
                base.clone(),
                theme.text_secondary.into(),
            );
            labels.push(Label {
                line,
                x: r.x + 6.,
                y: r.y + 19.,
            });
        }
    }
    labels
}

fn shape_label(
    window: &mut Window,
    text: String,
    max_width: f32,
    font_size: Pixels,
    font: gpui::Font,
    color: Hsla,
) -> gpui::ShapedLine {
    let approx_chars = (max_width / 6.8).floor() as usize;
    let display: SharedString = if text.chars().count() > approx_chars {
        let mut s: String = text.chars().take(approx_chars.saturating_sub(1)).collect();
        s.push('…');
        s.into()
    } else {
        text.into()
    };

    let run = TextRun {
        len: display.len(),
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(display, font_size, &[run], None)
}
