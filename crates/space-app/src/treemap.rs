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
    let paint_tree = props.tree;
    let hovered = props.hovered;
    let selected = props.selected;
    let theme = props.theme;

    canvas(
        move |bounds: Bounds<Pixels>, _window: &mut Window, _cx: &mut App| {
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
            }
        },
        move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
            let st = paint_state.borrow();
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            let base_font = window.text_style().font();
            let mut bold_font = base_font.clone();
            bold_font.weight = FontWeight::SEMIBOLD;

            for item in &st.items {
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
                let normal = theme.treemap_fill(item.kind, item.section, item.depth);
                let fill_color = match props.paint {
                    Paint::Folders => normal,
                    Paint::Growth => match props.growth.get(&item.node) {
                        Some(&n) if n > 0 => theme.warning_soft.into(),
                        Some(_) => theme.accent_soft.into(),
                        None => theme.card_muted.into(),
                    },
                    Paint::Kind => {
                        let name = &paint_tree.nodes[item.node as usize].lname;
                        let section = name.rsplit_once('.').map_or(0, |(_, ext)| {
                            ext.bytes()
                                .fold(0u16, |h, b| h.wrapping_mul(31).wrapping_add(b as u16))
                        });
                        theme.treemap_fill(item.kind, section, item.depth)
                    }
                    Paint::Risk => {
                        use space_ai::rules::{RiskTier, classify_path};
                        let path = paint_tree.path_of(item.node);
                        let tier = if space_ai::store::overlaps(&path, &props.protected) {
                            Some(RiskTier::Redline)
                        } else {
                            classify_path(&path).map(|r| r.tier)
                        };
                        match tier {
                            Some(RiskTier::Tier0Safe) => theme.success_soft,
                            Some(RiskTier::Redline) => theme.danger_soft,
                            Some(_) => theme.warning_soft,
                            None => theme.card_muted,
                        }
                        .into()
                    }
                };
                let pending = item.kind != ItemKind::Group && props.pending.contains(&item.node);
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

                // Draw crisp labels for boxes large enough to remain uncluttered.
                let label_color = theme.treemap_label_color(item.kind);
                if item.has_header && r.w >= 64.0 && r.h >= 24.0 {
                    let mut name = paint_tree.chain_label(item.chain_start, item.node);
                    if pending {
                        name.insert_str(0, "✓ ");
                    }
                    let text_str = if r.w >= 150.0 {
                        format!("{name}  {}", format_bytes(item.value))
                    } else {
                        name
                    };
                    paint_clipped_label(
                        window,
                        cx,
                        &text_str,
                        point(px(ox + r.x + 6.0), px(oy + r.y + 3.0)),
                        r.w - 12.0,
                        px(11.5),
                        bold_font.clone(),
                        label_color,
                    );
                } else if item.kind != ItemKind::DirOpen && r.w >= 54.0 && r.h >= 22.0 {
                    let mut title = match item.kind {
                        ItemKind::Group => format!("+{} 项", item.count),
                        _ => paint_tree.chain_label(item.chain_start, item.node),
                    };
                    if pending {
                        title.insert_str(0, "✓ ");
                    }
                    paint_clipped_label(
                        window,
                        cx,
                        &title,
                        point(px(ox + r.x + 6.0), px(oy + r.y + 4.0)),
                        r.w - 12.0,
                        px(11.5),
                        base_font.clone(),
                        label_color,
                    );
                    if r.h >= 38.0 && r.w >= 64.0 {
                        let size_str = format_bytes(item.value);
                        let dim: Hsla = theme.text_secondary.into();
                        paint_clipped_label(
                            window,
                            cx,
                            &size_str,
                            point(px(ox + r.x + 6.0), px(oy + r.y + 19.0)),
                            r.w - 12.0,
                            px(10.5),
                            base_font.clone(),
                            dim,
                        );
                    }
                }
            }

            // Overlay Apple Blue highlight border for hovered and selected boxes.
            for (target, border_w, alpha) in
                [(hovered, 1.5f32, 0.75f32), (selected, 2.2f32, 1.0f32)]
            {
                let Some(tid) = target else { continue };
                if let Some(it) = st.items.iter().rev().find(|it| {
                    it.kind != ItemKind::Group && (it.node == tid || it.chain_start == tid)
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
fn paint_clipped_label(
    window: &mut Window,
    cx: &mut App,
    text: &str,
    origin: gpui::Point<Pixels>,
    max_width: f32,
    font_size: Pixels,
    font: gpui::Font,
    color: Hsla,
) {
    if max_width <= 8.0 || text.is_empty() {
        return;
    }
    let approx_chars = (max_width / 6.8).floor() as usize;
    let display: SharedString = if approx_chars < 3 {
        return;
    } else if text.chars().count() > approx_chars {
        let mut s: String = text.chars().take(approx_chars.saturating_sub(1)).collect();
        s.push('…');
        s.into()
    } else {
        text.to_string().into()
    };

    let run = TextRun {
        len: display.len(),
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(display, font_size, &[run], None);
    let _ = line.paint(origin, px(16.0), TextAlign::Left, None, window, cx);
}
