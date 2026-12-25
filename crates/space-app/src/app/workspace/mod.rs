mod lifecycle;
mod navigation;
mod view_jobs;
use super::*;
use std::{collections::VecDeque, mem::swap, path::Path};
pub(crate) use view_jobs::{Ranking, ViewJobs};

#[derive(Clone)]
pub(crate) struct PreparedScan {
    pub(super) inventory: Arc<insights::Inventory>,
    pub(super) timeline: Arc<Vec<space_ai::timeline::Sample>>,
    pub(super) history_error: Option<String>,
    pub(super) tree: Arc<Tree>,
    pub(super) full: Arc<Values>,
    pub(super) visible: Arc<Values>,
    pub(super) candidates: Arc<Vec<SelectableCleanupItem>>,
    pub(super) protected_count: usize,
    pub(super) errors: ReadErrors,
    pub(super) mft: bool,
    pub(super) finished: i64,
}

impl PreparedScan {
    pub(super) fn build(tree: Arc<Tree>, errors: ReadErrors, mft: bool) -> Self {
        let full =
            Arc::new(tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false));
        let visible = if tree.unknown_id != space_core::model::NONE
            && tree.nodes[tree.unknown_id as usize].alloc > 0
        {
            let mut size = full.size.clone();
            let unknown = tree.unknown_id as usize;
            size[unknown] = tree.nodes[unknown].alloc;
            size[tree.root as usize] = size[tree.root as usize].saturating_add(size[unknown]);
            Arc::new(Values {
                size,
                files: full.files.clone(),
            })
        } else {
            full.clone()
        };
        let report = quick_scan_tree(&tree, &full, 1 << 20);
        let protected_count = report.protected_redline_count;
        let inventory = Arc::new(insights::Inventory::build(&tree, &full));
        let mut candidates: Vec<_> = report
            .tier0
            .into_iter()
            .chain(report.tier1)
            .chain(report.tier2)
            .filter_map(|c| cleanup::candidate(&tree, &full, c.node, false))
            .collect();
        let build = dev_cache::find(&tree, &full, tree.root);
        candidates.retain(|item| {
            !build.iter().any(|id| {
                tree.subtree(item.node).contains(id) || tree.subtree(*id).contains(&item.node)
            })
        });
        candidates.extend(
            build
                .into_iter()
                .filter_map(|id| cleanup::candidate(&tree, &full, id, false)),
        );
        candidates.extend(opportunities::shortlist(
            &tree,
            &full,
            &[tree.root],
            Some(&inventory),
            now_unix_secs(),
            |_| true,
        ));
        Self {
            inventory,
            timeline: Default::default(),
            history_error: None,
            tree,
            full,
            visible,
            candidates: Arc::new(candidates),
            protected_count,
            errors,
            mft,
            finished: now_unix_secs(),
        }
    }
}

// Dropping millions of boxed names on the window thread stalls the first
// frame of a refresh, even though the replacement scan is already ready.
pub(super) fn retire_scan(scan: PreparedScan) {
    if scan.tree.nodes.len() >= 50_000 {
        std::thread::spawn(move || drop(scan));
    }
}

// Keep an unfiltered baseline even when the active view has a size mode or filter.
// The large allocations (tree and values) are shared with the live view via Arc.
#[derive(Default)]
pub(crate) struct ScanCache {
    pub(super) current: Option<PreparedScan>,
    pub(super) recent: VecDeque<CachedScope>,
    pub(crate) restored: bool,
}

pub(super) struct CachedScope {
    pub(super) scan: PreparedScan,
    pub(super) view: SavedView,
}

// Produced entirely on the scan thread. Only an accepted result may write
// history: cancellation and obsolete background results stay side-effect free.
pub(super) struct CompletedScan {
    pub(super) entry: CachedScope,
    pub(super) snapshot: space_core::history::HistorySnapshot,
}

// Node IDs, filtered values and list rows belong to this exact scan. Move them
// together so restoring a filter doesn't also clear the selection or group.
pub(super) struct SavedView {
    pub(super) view_root: u32,
    pub(super) selected_node: Option<u32>,
    pub(super) history_back: Vec<u32>,
    pub(super) history_forward: Vec<u32>,
    pub(super) expanded: Arc<HashSet<u32>>,
    pub(super) explorer: explorer::Explorer,
    pub(super) detail: DetailPreset,
    pub(super) vals: Option<Arc<Values>>,
    pub(super) vals_ver: u64,
    pub(super) filter_input: String,
    pub(super) applied_query: String,
    pub(super) filter_idx: Option<usize>,
    pub(super) show_filters: bool,
    pub(super) tab: MainTab,
    pub(super) cleanup_page: CleanupPage,
    pub(super) low_only: bool,
    pub(super) software_by_risk: bool,
    pub(super) rank_desc: bool,
    pub(super) rank_limit: usize,
    pub(super) changes: Vec<FolderChange>,
    pub(super) changes_limit: usize,
    pub(super) prev_snapshot_time: Option<i64>,
    pub(super) comparison_exclusions: usize,
    pub(super) dup_min_idx: usize,
    pub(super) dup_scope: Option<u32>,
    pub(super) dup_groups: Vec<DuplicateGroup>,
    pub(super) expanded_dupes: HashSet<usize>,
    pub(super) dup_limit: usize,
}

impl SavedView {
    pub(super) fn new(scan: &PreparedScan) -> Self {
        Self {
            view_root: scan.tree.root,
            selected_node: Some(scan.tree.root),
            history_back: Vec::new(),
            history_forward: Vec::new(),
            expanded: Default::default(),
            explorer: Default::default(),
            detail: DetailPreset::Balanced,
            vals: Some(scan.visible.clone()),
            vals_ver: 0,
            filter_input: String::new(),
            applied_query: String::new(),
            filter_idx: None,
            show_filters: false,
            tab: MainTab::Treemap,
            cleanup_page: CleanupPage::Suggestions,
            low_only: false,
            software_by_risk: false,
            rank_desc: true,
            rank_limit: 50,
            changes: Vec::new(),
            changes_limit: 40,
            prev_snapshot_time: None,
            comparison_exclusions: 0,
            dup_min_idx: 1,
            dup_scope: None,
            dup_groups: Vec::new(),
            expanded_dupes: HashSet::new(),
            dup_limit: 25,
        }
    }

    pub(super) fn swap_with(&mut self, app: &mut SpaceCleanerApp) {
        swap(&mut self.view_root, &mut app.view_root);
        swap(&mut self.selected_node, &mut app.selected_node);
        swap(&mut self.history_back, &mut app.history_back);
        swap(&mut self.history_forward, &mut app.history_forward);
        swap(&mut self.expanded, &mut app.expanded);
        swap(&mut self.explorer, &mut app.explorer);
        swap(&mut self.detail, &mut app.detail);
        swap(&mut self.vals, &mut app.vals);
        swap(&mut self.vals_ver, &mut app.vals_ver);
        swap(&mut self.filter_input, &mut app.filter_input);
        swap(&mut self.applied_query, &mut app.applied_query);
        swap(&mut self.filter_idx, &mut app.filter_idx);
        swap(&mut self.show_filters, &mut app.show_filters);
        swap(&mut self.tab, &mut app.tab);
        swap(&mut self.cleanup_page, &mut app.cleanup_page);
        swap(&mut self.low_only, &mut app.low_only);
        swap(&mut self.software_by_risk, &mut app.insights.by_risk);
        swap(&mut self.rank_desc, &mut app.rank_desc);
        swap(&mut self.rank_limit, &mut app.rank_limit);
        swap(&mut self.changes, &mut app.changes);
        swap(&mut self.changes_limit, &mut app.changes_limit);
        swap(&mut self.prev_snapshot_time, &mut app.prev_snapshot_time);
        swap(
            &mut self.comparison_exclusions,
            &mut app.comparison_exclusions,
        );
        swap(&mut self.dup_min_idx, &mut app.dup_min_idx);
        swap(&mut self.dup_scope, &mut app.dup_scope);
        swap(&mut self.dup_groups, &mut app.dup_groups);
        swap(&mut self.expanded_dupes, &mut app.expanded_dupes);
        swap(&mut self.dup_limit, &mut app.dup_limit);
    }

    // A rescan can keep preferences and resolve the directory by path, but no
    // node-based selection, navigation history or duplicate result can migrate.
    pub(super) fn inherit_preferences(&mut self, old: Self, previous: &Tree, tree: &Tree) {
        self.view_root = tree
            .find_node_by_path(&previous.path_of(old.view_root))
            .filter(|&id| tree.nodes[id as usize].is_dir())
            .unwrap_or(tree.root);
        self.selected_node = Some(self.view_root);
        self.explorer.mode = old.explorer.mode;
        self.explorer.paint = old.explorer.paint;
        self.explorer.logical = old.explorer.logical;
        self.explorer.split_height = old.explorer.split_height;
        self.detail = old.detail;
        self.filter_input = old.filter_input;
        self.applied_query = old.applied_query;
        self.filter_idx = old.filter_idx;
        self.show_filters = old.show_filters;
        self.tab = old.tab;
        self.cleanup_page = old.cleanup_page;
        self.low_only = old.low_only;
        self.software_by_risk = old.software_by_risk;
        self.rank_desc = old.rank_desc;
        self.dup_min_idx = old.dup_min_idx;
    }

    pub(super) fn compare_snapshot(
        &mut self,
        scan: &PreparedScan,
        prev_snap: &space_core::history::HistorySnapshot,
    ) {
        let tree = &scan.tree;
        (self.comparison_exclusions, self.changes) =
            space_core::history::compare(tree, &scan.full, prev_snap);
        self.prev_snapshot_time = Some(prev_snap.time);
        self.explorer.growth = Arc::new(
            self.changes
                .iter()
                .filter_map(|c| c.node_id.map(|id| (id, c.delta_bytes)))
                .collect(),
        );
    }
}
impl CompletedScan {
    pub(super) fn prepare(mut scan: PreparedScan, elevated: bool) -> Self {
        let mut view = SavedView::new(&scan);
        let target = &scan.tree.root_path;
        match space_core::history::period_baseline(target, elevated, scan.finished, 0) {
            Ok(Some(previous)) => view.compare_snapshot(&scan, &previous),
            Ok(None) => {}
            Err(e) => scan.history_error = Some(format!("历史读取失败：{e}")),
        }
        let now_snap = capture_snapshot(&scan.tree, &scan.full, scan.finished, elevated);
        let sample = trends::sample(
            &scan.tree,
            &scan.full,
            &scan.inventory,
            scan.finished,
            scan.errors.total > 0 || !now_snap.incomplete.is_empty(),
            &now_snap.incomplete,
        );
        scan.timeline = Arc::new(vec![sample]);
        Self {
            entry: CachedScope { scan, view },
            snapshot: now_snap,
        }
    }
    pub(super) fn accept(self, tx: Sender<AsyncAiMsg>) -> CachedScope {
        let Self { entry, snapshot } = self;
        let scan = &entry.scan;
        let target = scan.tree.root_path.clone();
        let sample = scan.timeline[0].clone();
        let tree = Arc::downgrade(&scan.tree);
        // The private store takes an interprocess lock and uses DPAPI. Don't
        // block the UI while another instance is updating the same archive.
        std::thread::spawn(move || {
            let saved =
                save_snapshot(&target, &snapshot).map_err(|e| format!("目录快照未保存：{e}"));
            let result = space_ai::timeline::record(&target, snapshot.elevated, sample)
                .map_err(|e| format!("时间线未保存：{e}"));
            let _ = tx.send(AsyncAiMsg::Timeline(tree, saved.and(result)));
        });
        entry
    }
}

pub(crate) fn same_scope(a: &Path, b: &Path) -> bool {
    a == b
        || (space_core::model::is_windows_drive_root(a)
            && space_core::model::is_windows_drive_root(b)
            && a.as_os_str().as_encoded_bytes()[0]
                .eq_ignore_ascii_case(&b.as_os_str().as_encoded_bytes()[0]))
}

impl ScanCache {
    pub(crate) fn inactive_count(&self) -> usize {
        self.recent.len()
    }
    pub(crate) fn clear_inactive(&mut self) {
        let entries = std::mem::take(&mut self.recent);
        if !entries.is_empty() {
            std::thread::spawn(move || drop(entries));
        }
    }
    pub(super) fn candidates(
        &self,
        tree: &Arc<Tree>,
    ) -> Option<(usize, Arc<Vec<SelectableCleanupItem>>)> {
        let scan = self
            .current
            .as_ref()
            .filter(|s| Arc::ptr_eq(&s.tree, tree))?;
        Some((scan.protected_count, scan.candidates.clone()))
    }
    pub(in crate::app) fn sync_after_cleanup(
        &mut self,
        tree: &Arc<Tree>,
        full: &Arc<Values>,
        visible: &Arc<Values>,
        live_items: &[SelectableCleanupItem],
    ) {
        if let Some(scan) = self.current.as_mut().filter(|s| Arc::ptr_eq(&s.tree, tree)) {
            scan.full = full.clone();
            scan.visible = visible.clone();
            scan.candidates = Arc::new(
                scan.candidates
                    .iter()
                    .filter_map(|c| {
                        live_items
                            .iter()
                            .find(|live| live.path == c.path)
                            .map(|live| {
                                let mut copy = c.clone();
                                copy.bytes = live.bytes;
                                copy
                            })
                    })
                    .collect(),
            );
        }
    }
    pub(super) fn finish_background(&mut self, scan: CompletedScan, tx: Sender<AsyncAiMsg>) {
        if self.timestamp(&scan.entry.scan.tree.root_path).is_some() {
            return;
        }
        self.remember(scan.accept(tx));
    }

    pub(super) fn take(&mut self, path: &Path) -> Option<CachedScope> {
        let idx = self
            .recent
            .iter()
            .position(|s| same_scope(&s.scan.tree.root_path, path))?;
        self.recent.remove(idx)
    }
    pub(super) fn remember(&mut self, entry: CachedScope) {
        self.take(&entry.scan.tree.root_path);
        self.recent.push_front(entry);
        // A large system drive must still survive a round trip. Trim older
        // inactive scans first; never evict the one we just left.
        let keep = Self::remaining_slots(self.recent.iter().map(|s| s.scan.tree.nodes.len()));
        if self.recent.len() > keep {
            let retired = self.recent.split_off(keep);
            std::thread::spawn(move || drop(retired));
        }
    }
    pub(crate) fn timestamp(&self, path: &Path) -> Option<i64> {
        self.current
            .iter()
            .chain(self.recent.iter().map(|c| &c.scan))
            .find(|s| same_scope(&s.tree.root_path, path))
            .map(|s| s.finished)
    }

    pub(super) fn remaining_slots(sizes: impl Iterator<Item = usize>) -> usize {
        let mut nodes = 0;
        sizes
            .take(4)
            .take_while(|n| {
                nodes += n;
                nodes <= 3_000_000
            })
            .count()
            .max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_core::{model::NodeKind, scan::RawNode};
    fn dir(name: &str, children: Vec<RawNode>) -> RawNode {
        RawNode {
            name: name.into(),
            kind: NodeKind::Dir,
            alloc: 0,
            apparent: 0,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children,
        }
    }
    fn entry(name: &str) -> CachedScope {
        let raw = dir(
            name,
            vec![dir("docs", vec![dir("a", vec![]), dir("b", vec![])])],
        );
        let tree = Arc::new(Tree::from_scan(raw, PathBuf::from(name)));
        let errors = ReadErrors {
            total: 3,
            denied: 2,
            missing: 1,
            busy: 0,
        };
        let scan = PreparedScan::build(tree, errors, false);
        let view = SavedView::new(&scan);
        CachedScope { scan, view }
    }

    fn browse(view: &mut SavedView) {
        view.view_root = 1;
        view.selected_node = Some(3);
        view.history_back.push(0);
        view.history_forward.push(2);
        view.expanded = Arc::new(HashSet::from([2]));
        view.explorer.collapsed = Arc::new(HashSet::from([3]));
        view.explorer.mode = explorer::Mode::Mixed;
        view.explorer.split_height = Some(200.);
        view.explorer.logical = true;
        view.explorer.multi.extend([2, 3]);
        view.explorer.group = Some((1, 2));
        view.explorer.anchor = Some(2);
        view.filter_input = "new draft".into();
        view.applied_query = "*.log".into();
        view.software_by_risk = true;
        view.rank_desc = false;
        view.rank_limit = 150;
        view.tab = MainTab::Cleanup;
        view.cleanup_page = CleanupPage::Pending;
        view.dup_scope = Some(1);
        view.dup_groups.push(DuplicateGroup {
            nodes: vec![2, 3],
            size: 42,
        });
        view.expanded_dupes.insert(0);
        view.prev_snapshot_time = Some(123);
        view.comparison_exclusions = 2;
    }

    #[test]
    fn late_background_refresh_cannot_replace_the_active_or_saved_workspace() {
        let mut cache = ScanCache::default();
        let mut active = entry(r"D:\sample");
        browse(&mut active.view);
        let original = active.scan.tree.clone();
        cache.current = Some(active.scan.clone());
        let late = || {
            let entry = entry(r"D:\sample");
            let snapshot = capture_snapshot(&entry.scan.tree, &entry.scan.full, 1, false);
            CompletedScan { entry, snapshot }
        };
        cache.finish_background(late(), mpsc::channel().0);
        assert!(cache.recent.is_empty());
        cache.current = None;
        cache.remember(active);
        cache.finish_background(late(), mpsc::channel().0);
        let hit = cache.take(Path::new(r"D:\sample")).unwrap();
        assert!(Arc::ptr_eq(&original, &hit.scan.tree));
        assert_eq!(hit.view.history_forward, [2]);
    }

    #[test]
    fn rescan_follows_directory_by_path_without_transplanting_node_ids() {
        for (child, expected) in [("docs", 2), ("elsewhere", 0)] {
            let mut old = entry(r"D:\sample");
            browse(&mut old.view);
            let tree = Tree::from_scan(
                dir("sample", vec![dir("new", vec![]), dir(child, vec![])]),
                old.scan.tree.root_path.clone(),
            );
            let scan = PreparedScan::build(Arc::new(tree), ReadErrors::default(), false);
            let mut view = SavedView::new(&scan);
            view.inherit_preferences(old.view, &old.scan.tree, &scan.tree);
            assert_eq!(view.view_root, expected);
            assert_eq!(view.selected_node, Some(expected));
            assert_eq!(view.applied_query, "*.log");
            assert_eq!(view.filter_input, "new draft");
            assert_eq!(view.cleanup_page, CleanupPage::Pending);
            assert!(view.software_by_risk);
            assert!(view.explorer.mode == explorer::Mode::Mixed);
            assert!(view.explorer.logical && !view.rank_desc);
            assert!(view.history_back.is_empty() && view.history_forward.is_empty());
            assert!(view.expanded.is_empty() && view.explorer.collapsed.is_empty());
            assert!(view.explorer.multi.is_empty() && view.explorer.anchor.is_none());
            assert!(view.explorer.group.is_none());
            assert!(view.dup_scope.is_none() && view.dup_groups.is_empty());
            assert!(view.expanded_dupes.is_empty());
            assert_eq!(view.comparison_exclusions, 0);
            assert_eq!(view.prev_snapshot_time, None);
        }
    }

    #[test]
    fn partial_comparison_and_growth_stay_with_the_cached_scan() {
        let mut scope = entry(r"D:\sample");
        let scan = &scope.scan;
        let mut before = capture_snapshot(&scan.tree, &scan.full, 123, is_elevated());
        before.incomplete.push("docs/a".into());
        for path in ["docs", "docs/a", "docs/b"] {
            before.sizes.insert(path.into(), 1 << 20);
        }
        scope.view.compare_snapshot(scan, &before);
        let mut cache = ScanCache::default();
        cache.remember(scope);
        let hit = cache.take(Path::new(r"D:\sample")).unwrap();
        assert_eq!(hit.view.comparison_exclusions, 1);
        assert_eq!(hit.view.prev_snapshot_time, Some(123));
        assert_eq!(hit.view.changes.len(), 1);
        assert_eq!(hit.view.changes[0].rel_path, "docs/b");
        assert_eq!(hit.view.explorer.growth[&3], -(1 << 20));
    }

    #[test]
    fn partial_scans_survive_multiple_switches_and_replace_by_scope() {
        let mut cache = ScanCache::default();
        let mut first = entry(r"D:\sample-one");
        browse(&mut first.view);
        let original = first.scan.tree.clone();
        cache.remember(first);
        cache.remember(entry(r"D:\sample-two"));
        cache.remember(entry(r"D:\sample-three"));
        let hit = cache.take(r"D:\sample-one".as_ref()).unwrap();
        assert!(Arc::ptr_eq(&hit.scan.tree, &original));
        assert_eq!(hit.scan.errors.denied, 2);
        let view = hit.view;
        assert_eq!(view.prev_snapshot_time, Some(123));
        assert_eq!(view.comparison_exclusions, 2);
        assert_eq!(view.view_root, 1);
        assert_eq!(view.selected_node, Some(3));
        assert_eq!(view.history_back, [0]);
        assert_eq!(view.history_forward, [2]);
        assert!(view.expanded.contains(&2) && view.explorer.collapsed.contains(&3));
        assert_eq!(view.explorer.group, Some((1, 2)));
        assert_eq!(view.explorer.anchor, Some(2));
        assert_eq!(view.explorer.multi, [2, 3].into());
        assert_eq!(view.explorer.split_height, Some(200.));
        assert_eq!(view.applied_query, "*.log");
        assert_eq!(view.tab, MainTab::Cleanup);
        assert_eq!(view.cleanup_page, CleanupPage::Pending);
        assert!(!view.rank_desc);
        assert_eq!(view.rank_limit, 150);
        assert_eq!(view.dup_scope, Some(1));
        assert_eq!(view.dup_groups[0].nodes, [2, 3]);
        assert!(view.expanded_dupes.contains(&0));
        cache.remember(entry(r"D:\sample-two"));
        assert_eq!(cache.recent.len(), 2);
        assert!(same_scope(Path::new(r"c:\"), Path::new("C:/")));
    }
    #[test]
    fn cache_keeps_the_last_large_drive_but_bounds_older_entries() {
        assert_eq!(
            ScanCache::remaining_slots([1_500_000, 900_000, 800_000].into_iter()),
            2
        );
        assert_eq!(ScanCache::remaining_slots([4_000_000, 100].into_iter()), 1);
        assert_eq!(ScanCache::remaining_slots([100; 10].into_iter()), 4);
    }
}
