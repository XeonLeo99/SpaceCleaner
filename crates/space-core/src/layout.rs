use crate::model::{NodeKind, Tree, Values};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x,
            y,
            w: w.max(0.0),
            h: h.max(0.0),
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn area(&self) -> f32 {
        self.w * self.h
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    pub fn shrink(&self, gx: f32, gy: f32) -> Self {
        let sx = gx.min((self.w - 1.0).max(0.0) * 0.5);
        let sy = gy.min((self.h - 1.0).max(0.0) * 0.5);
        Self::new(
            self.x + sx,
            self.y + sy,
            self.w - 2.0 * sx,
            self.h - 2.0 * sy,
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ItemKind {
    DirOpen,
    DirClosed,
    File,
    Free,
    Unknown,
    Group,
}

#[derive(Clone, Copy, Debug)]
pub struct LayoutItem {
    pub rect: RectF,
    pub kind: ItemKind,
    pub node: u32,
    pub chain_start: u32,
    pub depth: u16,
    pub value: u64,
    pub count: u32,
    pub has_header: bool,
    pub section: u16,
}

pub struct LayoutParams<'a> {
    pub max_depth: u32,
    pub expanded: &'a HashSet<u32>,
    pub collapsed: &'a HashSet<u32>,
    pub min_box: f32,
    pub header_h: f32,
    pub pad: f32,
    pub gap: f32,
}

enum Entry {
    Node(u32),
    Group(u32, u64),
}

pub fn compute_treemap(
    tree: &Tree,
    vals: &Values,
    root: u32,
    bounds: RectF,
    params: &LayoutParams<'_>,
) -> Vec<LayoutItem> {
    let mut out = Vec::new();
    if vals.size[root as usize] == 0 || bounds.w < 2.0 || bounds.h < 2.0 {
        return out;
    }
    let mut lay = Layouter {
        tree,
        vals,
        params,
        out: &mut out,
    };
    lay.place(root, bounds, 0, 0);
    out
}

pub fn hit_test(items: &[LayoutItem], x: f32, y: f32) -> Option<&LayoutItem> {
    items.iter().rev().find(|it| it.rect.contains(x, y))
}

struct Layouter<'a> {
    tree: &'a Tree,
    vals: &'a Values,
    params: &'a LayoutParams<'a>,
    out: &'a mut Vec<LayoutItem>,
}

impl Layouter<'_> {
    fn place(&mut self, id: u32, rect: RectF, depth: u32, section: u16) {
        let rect = if depth > 0 {
            let g = self.params.gap * 0.5;
            rect.shrink(g, g)
        } else {
            rect
        };
        if rect.w < 1.0 || rect.h < 1.0 {
            return;
        }

        let node = &self.tree.nodes[id as usize];
        let value = self.vals.size[id as usize];
        let kind = match node.kind {
            NodeKind::Dir => ItemKind::DirOpen,
            NodeKind::Free => ItemKind::Free,
            NodeKind::Unknown => ItemKind::Unknown,
            _ => ItemKind::File,
        };
        if kind != ItemKind::DirOpen {
            self.out.push(LayoutItem {
                rect,
                kind,
                node: id,
                chain_start: id,
                depth: depth as u16,
                value,
                count: 0,
                has_header: false,
                section,
            });
            return;
        }

        // Collapse single-folder chains (or >97% dominant single folder when rest is tiny).
        let chain_start = id;
        let mut id = id;
        if depth > 0 {
            let area = rect.area() as f64;
            let tiny = (self.params.min_box as f64 * 2.0).powi(2);
            loop {
                let n = &self.tree.nodes[id as usize];
                let total = self.vals.size[id as usize];
                let biggest = n
                    .children
                    .iter()
                    .copied()
                    .filter(|&c| self.vals.size[c as usize] > 0)
                    .max_by_key(|&c| self.vals.size[c as usize]);
                let Some(big) = biggest else { break };
                if self.tree.nodes[big as usize].kind != NodeKind::Dir || total == 0 {
                    break;
                }
                let rest = (total - self.vals.size[big as usize]) as f64 / total as f64;
                if rest == 0.0 || (rest < 0.03 && rest * area < tiny) {
                    id = big;
                } else {
                    break;
                }
            }
        }

        let node = &self.tree.nodes[id as usize];
        let p = self.params;
        let header = depth > 0 && rect.h >= p.header_h + 12.0 && rect.w >= 44.0;
        let top_inset = if header {
            p.header_h
        } else if depth > 0 {
            p.pad
        } else {
            0.0
        };
        let side_inset = if depth > 0 { p.pad } else { 0.0 };
        let inner = RectF::new(
            rect.x + side_inset,
            rect.y + top_inset,
            rect.w - 2.0 * side_inset,
            rect.h - top_inset - side_inset,
        );

        let can_open = (depth < p.max_depth || p.expanded.contains(&id))
            && (depth == 0 || !p.collapsed.contains(&id))
            && inner.w >= p.min_box.max(4.0)
            && inner.h >= p.min_box.max(4.0)
            && !node.children.is_empty();

        let idx = self.out.len();
        self.out.push(LayoutItem {
            rect,
            kind: if can_open {
                ItemKind::DirOpen
            } else {
                ItemKind::DirClosed
            },
            node: id,
            chain_start,
            depth: depth as u16,
            value,
            count: 0,
            has_header: header && can_open,
            section,
        });
        if !can_open {
            return;
        }

        // Only sort boxes that can actually appear. The old sorted-tail rule
        // always showed the largest child and never grouped a single item.
        let total = self.vals.size[id as usize];
        let scale = inner.area() as f64 / total.max(1) as f64;
        let min_area = (p.min_box * p.min_box) as f64;
        let mut kids = Vec::new();
        let mut tiny_count = 0u32;
        let mut tiny_bytes = 0u64;
        let mut biggest = None;
        let mut second = None;
        let key = |(id, bytes): (u32, u64)| (std::cmp::Reverse(bytes), id);
        for &child in &node.children {
            let bytes = self.vals.size[child as usize];
            if bytes == 0 {
                continue;
            }
            let entry = (child, bytes);
            if bytes as f64 * scale >= min_area {
                kids.push(entry);
                continue;
            }
            tiny_count += 1;
            tiny_bytes = tiny_bytes.saturating_add(bytes);
            if biggest.is_none_or(|old| key(entry) < key(old)) {
                second = biggest;
                biggest = Some(entry);
            } else if tiny_count == 2 {
                second = Some(entry);
            }
        }
        if (kids.is_empty() || tiny_count == 1)
            && let Some(largest) = biggest
        {
            kids.push(largest);
            tiny_count -= 1;
            tiny_bytes -= largest.1;
            if tiny_count == 1
                && let Some(last) = second
            {
                kids.push(last);
                tiny_count = 0;
            }
        }
        if kids.is_empty() {
            self.out[idx].kind = ItemKind::DirClosed;
            self.out[idx].has_header = false;
            return;
        }
        kids.sort_unstable_by_key(|&pair| key(pair));
        let mut entries: Vec<_> = kids
            .into_iter()
            .map(|(id, bytes)| (Entry::Node(id), bytes as f64 * scale))
            .collect();
        let rest_area = tiny_bytes as f64 * scale;
        if tiny_count > 0 && rest_area >= 4.0 {
            entries.push((Entry::Group(tiny_count, tiny_bytes), rest_area));
        }

        let rects = squarify(&entries, inner);
        for (i, ((entry, _), r)) in entries.into_iter().zip(rects).enumerate() {
            let sec = if depth == 0 { i as u16 } else { section };
            match entry {
                Entry::Node(c) => self.place(c, r, depth + 1, sec),
                Entry::Group(count, bytes) => {
                    let g = self.params.gap * 0.5;
                    let r = r.shrink(g, g);
                    if r.w >= 1.0 && r.h >= 1.0 {
                        self.out.push(LayoutItem {
                            rect: r,
                            kind: ItemKind::Group,
                            node: id,
                            chain_start: id,
                            depth: (depth + 1) as u16,
                            value: bytes,
                            count,
                            has_header: false,
                            section: sec,
                        });
                    }
                }
            }
        }
    }
}

fn worst_ratio(row: &[f64], row_sum: f64, short_side: f64) -> f64 {
    if row.is_empty() || short_side <= 0.0 || row_sum <= 0.0 {
        return f64::INFINITY;
    }
    let s2 = short_side * short_side;
    let sum2 = row_sum * row_sum;
    let max_a = row[0];
    let min_a = *row.last().unwrap_or(&max_a);
    let r1 = (s2 * max_a) / sum2;
    let r2 = sum2 / (s2 * min_a.max(1e-9));
    r1.max(r2)
}

fn squarify(entries: &[(Entry, f64)], mut rem: RectF) -> Vec<RectF> {
    let mut out = Vec::with_capacity(entries.len());
    let mut row: Vec<f64> = Vec::new();
    let mut row_sum = 0.0f64;

    let flush = |row: &mut Vec<f64>, row_sum: &mut f64, rem: &mut RectF, out: &mut Vec<RectF>| {
        if row.is_empty() {
            return;
        }
        let horizontal = rem.w >= rem.h;
        if horizontal {
            let strip_w = if rem.h > 0.0 {
                (*row_sum / rem.h as f64) as f32
            } else {
                0.0
            }
            .min(rem.w);
            let mut cy = rem.y;
            for (idx, &a) in row.iter().enumerate() {
                let h = if idx + 1 == row.len() {
                    (rem.bottom() - cy).max(0.0)
                } else if strip_w > 0.0 {
                    (a / strip_w as f64) as f32
                } else {
                    0.0
                };
                out.push(RectF::new(rem.x, cy, strip_w, h));
                cy += h;
            }
            rem.x += strip_w;
            rem.w = (rem.w - strip_w).max(0.0);
        } else {
            let strip_h = if rem.w > 0.0 {
                (*row_sum / rem.w as f64) as f32
            } else {
                0.0
            }
            .min(rem.h);
            let mut cx = rem.x;
            for (idx, &a) in row.iter().enumerate() {
                let w = if idx + 1 == row.len() {
                    (rem.right() - cx).max(0.0)
                } else if strip_h > 0.0 {
                    (a / strip_h as f64) as f32
                } else {
                    0.0
                };
                out.push(RectF::new(cx, rem.y, w, strip_h));
                cx += w;
            }
            rem.y += strip_h;
            rem.h = (rem.h - strip_h).max(0.0);
        }
        row.clear();
        *row_sum = 0.0;
    };

    for &(_, area) in entries {
        let short_side = rem.w.min(rem.h) as f64;
        if row.is_empty() {
            row.push(area);
            row_sum = area;
            continue;
        }
        let cur_worst = worst_ratio(&row, row_sum, short_side);
        row.push(area);
        let next_worst = worst_ratio(&row, row_sum + area, short_side);
        if next_worst <= cur_worst {
            row_sum += area;
        } else {
            row.pop();
            flush(&mut row, &mut row_sum, &mut rem, &mut out);
            row.push(area);
            row_sum = area;
        }
    }
    flush(&mut row, &mut row_sum, &mut rem, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::Filter;
    use crate::model::{NodeKind, SizeMode, Tree};
    use crate::scan::RawNode;
    use std::path::PathBuf;

    #[test]
    fn tiny_tail_preserves_largest_ties_and_does_not_group_one_item() {
        let leaf = |bytes| RawNode {
            name: "leaf".into(),
            kind: NodeKind::File,
            alloc: bytes,
            apparent: bytes,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children: vec![],
        };
        let params = LayoutParams {
            max_depth: 1,
            expanded: &HashSet::new(),
            collapsed: &HashSet::new(),
            min_box: 20.,
            header_h: 12.,
            pad: 0.,
            gap: 0.,
        };
        for (sizes, group) in [
            (vec![3, 4], None),
            (vec![3, 4, 4], Some((2, 7))),
            (vec![6, 2, 1, 1], Some((3, 4))),
        ] {
            let raw = RawNode {
                kind: NodeKind::Dir,
                children: sizes.iter().copied().map(leaf).collect(),
                ..leaf(0)
            };
            let tree = Tree::from_scan(raw, r"D:\test_layout".into());
            let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
            let items = compute_treemap(&tree, &vals, 0, RectF::new(0., 0., 20., 20.), &params);
            assert_eq!(items[1].node, if sizes[0] == 6 { 1 } else { 2 });
            assert_eq!(
                items
                    .iter()
                    .find(|i| i.kind == ItemKind::Group)
                    .map(|i| (i.count, i.value)),
                group
            );
            assert_eq!(
                items.iter().skip(1).map(|item| item.value).sum::<u64>(),
                vals.size[0]
            );
        }
    }

    #[test]
    fn treemap_squarify_and_chain_collapse() {
        let leaf = RawNode {
            name: "payload.bin".into(),
            kind: NodeKind::File,
            alloc: 1000,
            apparent: 1000,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children: vec![],
        };
        let raw = RawNode {
            name: "root".into(),
            kind: NodeKind::Dir,
            alloc: 0,
            apparent: 0,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children: vec![
                RawNode {
                    name: "a".into(),
                    kind: NodeKind::Dir,
                    alloc: 0,
                    apparent: 0,
                    mtime: 0,
                    ctime: 0,
                    atime: 0,
                    flags: 0,
                    children: vec![RawNode {
                        name: "b".into(),
                        kind: NodeKind::Dir,
                        alloc: 0,
                        apparent: 0,
                        mtime: 0,
                        ctime: 0,
                        atime: 0,
                        flags: 0,
                        children: vec![leaf],
                    }],
                },
                RawNode {
                    name: "other.bin".into(),
                    kind: NodeKind::File,
                    alloc: 500,
                    apparent: 500,
                    mtime: 0,
                    ctime: 0,
                    atime: 0,
                    flags: 0,
                    children: vec![],
                },
            ],
        };
        let tree = Tree::from_scan(raw, PathBuf::from(r"D:\nonexistent_test"));
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let expanded = HashSet::new();
        let params = LayoutParams {
            collapsed: &HashSet::new(),
            max_depth: 4,
            expanded: &expanded,
            min_box: 12.0,
            header_h: 22.0,
            pad: 3.0,
            gap: 2.0,
        };
        let items = compute_treemap(
            &tree,
            &vals,
            tree.root,
            RectF::new(0.0, 0.0, 800.0, 600.0),
            &params,
        );
        assert!(items.len() >= 3);
        let merged = items
            .iter()
            .find(|it| it.chain_start != it.node)
            .expect("single-child chain a/b should merge");
        assert_eq!(tree.chain_label(merged.chain_start, merged.node), "a / b");
        assert!(hit_test(&items, 400.0, 300.0).is_some());
    }
}
