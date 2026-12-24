use super::*;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Map,
    Mixed,
    List,
}
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Paint {
    #[default]
    Folders,
    Risk,
    Kind,
    Growth,
}

type ListKey = (u32, u64, Option<(u32, usize)>);
#[derive(Default)]
pub(crate) struct Explorer {
    pub mode: Mode,
    pub paint: Paint,
    pub multi: BTreeSet<u32>,
    pub ai: HashSet<u32>,
    pub collapsed: Arc<HashSet<u32>>,
    pub group: Option<(u32, usize)>,
    pub limit: usize,
    pub growth: Arc<HashMap<u32, i64>>,
    pub logical: bool,
    pub list_key: Option<ListKey>,
    sorted: usize,
    pub rows: Vec<u32>,
    pub anchor: Option<u32>,
    pub split_drag: Option<(f32, f32)>,
    pub split_height: Option<f32>,
}

impl Explorer {
    fn sort_through(&mut self, limit: usize, vals: &Values) {
        let end = limit.min(self.rows.len());
        if self.sorted >= end {
            return;
        }
        let key = |&id: &u32| (std::cmp::Reverse(vals.size[id as usize]), id);
        let rest = &mut self.rows[self.sorted..];
        let take = end - self.sorted;
        if take < rest.len() {
            rest.select_nth_unstable_by_key(take, key);
        }
        rest[..take].sort_unstable_by_key(key);
        self.sorted = end;
    }
}

impl SpaceCleanerApp {
    pub(crate) fn export_scan(&self, cx: &mut Context<Self>) {
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return;
        };
        let tree = tree.clone();
        let vals = vals.clone();
        let errors = self.scan_errors;
        let changes = self.changes.clone();
        let rx = cx.prompt_for_new_path(&tree.root_path, Some("SpaceCleaner-scan.json"));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = rx.await {
                let msg = cx
                    .background_executor()
                    .spawn(async move {
                        let summary = build_ai_summary(
                            &tree,
                            &vals,
                            tree.root,
                            10 * 1024 * 1024,
                            50,
                            50,
                            changes,
                        );
                        let report = serde_json::json!({"scan_errors":errors.total,"read_errors":errors,"summary":summary});
                        match std::fs::File::create_new(&path).and_then(|f| {
                            serde_json::to_writer_pretty(f, &report).map_err(std::io::Error::other)
                        }) {
                            Ok(()) => format!("已导出 {}", path.display()),
                            Err(e) => format!("导出失败，请选择新文件名：{e}"),
                        }
                    })
                    .await;
                let _ = this.update(cx, |a, cx| {
                    a.set_notice(msg);
                    cx.notify();
                });
            }
        })
        .detach();
    }
    pub(crate) fn jump_path(&mut self, path: &str) {
        let Some(tree) = &self.tree else {
            return;
        };
        let Some(id) = tree.find_node_by_path(Path::new(path)) else {
            self.set_notice("当前扫描中没有该路径");
            return;
        };
        let parent = tree.nodes[id as usize].parent;
        if self.filter_idx.is_some() || !self.applied_query.is_empty() {
            self.filter_input.clear();
            self.apply_filter(None);
        }
        self.tab = MainTab::Treemap;
        self.explorer.group = None;
        if parent != space_core::model::NONE {
            self.navigate_to(parent);
        } else {
            self.navigate_to(id);
        }
        self.select_node(id);
        self.explorer.mode = Mode::Mixed;
    }
    pub(crate) fn list_rows(&mut self) {
        if self.tab != MainTab::Treemap || self.explorer.mode == Mode::Map {
            return;
        }
        let (Some(tree), Some(vals)) = (&self.tree, &self.vals) else {
            return;
        };
        let key = (self.view_root, self.vals_ver, self.explorer.group);
        if self.explorer.list_key == Some(key) {
            self.explorer.sort_through(self.explorer.limit, vals);
            return;
        }
        let parent = self.explorer.group.map_or(self.view_root, |g| g.0);
        let mut rows: Vec<_> = tree.nodes[parent as usize]
            .children
            .iter()
            .copied()
            .filter(|&id| {
                !tree.nodes[id as usize].is_pseudo()
                    && (vals.size[id as usize] > 0
                        || vals.files[id as usize] > 0
                        || self.filter_idx.is_none() && self.applied_query.is_empty())
            })
            .collect();
        if let Some((_, count)) = self.explorer.group {
            rows.retain(|&id| vals.size[id as usize] > 0);
            let cut = rows.len().saturating_sub(count);
            if cut > 0 && cut < rows.len() {
                rows.select_nth_unstable_by_key(cut, |&id| {
                    (std::cmp::Reverse(vals.size[id as usize]), id)
                });
            }
            rows.drain(..cut);
        }
        self.explorer.rows = rows;
        self.explorer.list_key = Some(key);
        self.explorer.limit = 80;
        self.explorer.sorted = 0;
        self.explorer.sort_through(80, vals);
    }
    pub(crate) fn pick(&mut self, id: u32, ctrl: bool, shift: bool) {
        // A selection can originate on the map outside the current list page.
        if shift && let Some(vals) = &self.vals {
            self.explorer.sort_through(usize::MAX, vals);
        }
        if ctrl || shift {
            if self.explorer.multi.is_empty()
                && let Some(prev) = self.selected_node
                && prev != self.view_root
            {
                self.explorer.multi.insert(prev);
            }
            if shift
                && let Some(anchor) = self.explorer.anchor
                && let Some(start) = self.explorer.rows.iter().position(|&n| n == anchor)
                && let Some(end) = self.explorer.rows.iter().position(|&n| n == id)
            {
                self.explorer
                    .multi
                    .extend(&self.explorer.rows[start.min(end)..=start.max(end)]);
            } else if !self.explorer.multi.remove(&id) {
                self.explorer.multi.insert(id);
            }
            self.selected_node = Some(id);
            self.context_menu = None;
        } else {
            self.select_node(id);
        }
        if !shift {
            self.explorer.anchor = Some(id);
        }
    }
    pub(crate) fn batch_ai(&mut self) {
        if self.explorer.multi.len() > 20 {
            self.set_notice("一次可分析最多 20 个项目");
            return;
        }
        self.request(
            self.view_root,
            false,
            format!(
                "批量分析以下 {} 个项目，比较用途和清理影响。",
                self.explorer.multi.len()
            ),
            assistant::Intent::Batch,
        );
    }
    pub(crate) fn queue_multiple(&mut self) {
        let ids = self.explorer.multi.clone();
        let mut added = 0;
        for id in ids.iter().copied() {
            let Some(tree) = &self.tree else {
                break;
            };
            let path = tree.path_of(id);
            if self
                .cleanup_items
                .iter()
                .any(|i| i.selected && Path::new(&i.path) == path)
            {
                continue;
            }
            self.queue_node(id);
            if self
                .cleanup_items
                .iter()
                .any(|i| i.selected && Path::new(&i.path) == path)
            {
                added += 1;
            }
        }
        self.set_notice(format!(
            "已加入 {added} 项 · 已选或跳过 {} 项",
            ids.len() - added
        ));
    }
    pub(crate) fn scoped_candidates(&self, scope: &Path) -> Vec<usize> {
        let mut rows: Vec<_> = self
            .cleanup_items
            .iter()
            .enumerate()
            .filter(|(idx, i)| {
                i.source != "手动选择"
                    && (Path::new(&i.path) != scope || i.focused_review())
                    && Path::new(&i.path).starts_with(scope)
                    && !self.blocked(Path::new(&i.path))
                    && self.retention_allows(*idx)
            })
            .map(|(idx, _)| idx)
            .collect();
        rows.sort_by_key(|&i| self.cleanup_items[i].path.len());
        let mut parents = HashSet::new();
        let mut kept: Vec<usize> = vec![];
        for i in rows {
            let path = Path::new(&self.cleanup_items[i].path);
            if !path.ancestors().any(|p| parents.contains(p)) {
                parents.insert(path);
                kept.push(i);
            }
        }
        kept.sort_by_key(|&idx| {
            (
                self.cleanup_items[idx].tier != RiskTier::Tier0Safe,
                std::cmp::Reverse(self.cleanup_items[idx].bytes),
            )
        });
        kept
    }
    pub(crate) fn blocked(&self, path: &Path) -> bool {
        let p = &self.persisted.prefs;
        overlaps(path, &p.protected) || overlaps(path, &p.ignored)
    }
    pub(crate) fn exclude_path(&mut self, path: PathBuf, protect: bool) {
        if self.cleanup_busy {
            return;
        }
        if protect {
            self.persisted.prefs.protected.push(path);
        } else {
            self.persisted.prefs.ignored.push(path);
        }
        self.context_menu = None;
        self.reset_policy();
    }
    pub(crate) fn reset_policy(&mut self) {
        self.assistant.generation += 1;
        self.detach_analysis();
        self.refresh_candidates();
        self.save_preferences();
        self.set_notice("已更新保护与忽略规则");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incremental_pages_and_shift_ranges_match_full_sort() {
        let vals = Values {
            size: (0..600).map(|i| i * 73 % 19).collect(),
            files: Default::default(),
        };
        let mut explorer = Explorer {
            rows: (0..600).rev().collect(),
            ..Default::default()
        };
        let mut expected = explorer.rows.clone();
        expected.sort_by_key(|&i| (std::cmp::Reverse(vals.size[i as usize]), i));
        for end in [80, 180, 280, 600] {
            explorer.sort_through(end, &vals);
            assert_eq!(explorer.rows[..end], expected[..end]);
        }
    }
}
