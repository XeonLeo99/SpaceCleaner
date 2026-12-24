mod view_jobs;
use super::*;
use std::{collections::VecDeque, mem::swap, path::Path};
pub(crate) use view_jobs::{Ranking, ViewJobs};

#[derive(Clone)]
pub(crate) struct PreparedScan {
    inventory: Arc<insights::Inventory>,
    timeline: Arc<Vec<space_ai::timeline::Sample>>,
    history_error: Option<String>,
    tree: Arc<Tree>,
    full: Arc<Values>,
    visible: Arc<Values>,
    candidates: Arc<Vec<SelectableCleanupItem>>,
    protected_count: usize,
    errors: ReadErrors,
    mft: bool,
    finished: i64,
}

impl PreparedScan {
    fn build(tree: Arc<Tree>, errors: ReadErrors, mft: bool) -> Self {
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
fn retire_scan(scan: PreparedScan) {
    if scan.tree.nodes.len() >= 50_000 {
        std::thread::spawn(move || drop(scan));
    }
}

// Keep an unfiltered baseline even when the active view has a size mode or filter.
// The large allocations (tree and values) are shared with the live view via Arc.
#[derive(Default)]
pub(crate) struct ScanCache {
    current: Option<PreparedScan>,
    recent: VecDeque<CachedScope>,
    pub(crate) restored: bool,
}

struct CachedScope {
    scan: PreparedScan,
    view: SavedView,
}

// Produced entirely on the scan thread. Only an accepted result may write
// history: cancellation and obsolete background results stay side-effect free.
pub(super) struct CompletedScan {
    entry: CachedScope,
    snapshot: space_core::history::HistorySnapshot,
}

// Node IDs, filtered values and list rows belong to this exact scan. Move them
// together so restoring a filter doesn't also clear the selection or group.
struct SavedView {
    view_root: u32,
    selected_node: Option<u32>,
    history_back: Vec<u32>,
    history_forward: Vec<u32>,
    expanded: Arc<HashSet<u32>>,
    explorer: explorer::Explorer,
    detail: DetailPreset,
    vals: Option<Arc<Values>>,
    vals_ver: u64,
    filter_input: String,
    applied_query: String,
    filter_idx: Option<usize>,
    show_filters: bool,
    tab: MainTab,
    cleanup_page: CleanupPage,
    low_only: bool,
    software_by_risk: bool,
    rank_desc: bool,
    rank_limit: usize,
    changes: Vec<FolderChange>,
    changes_limit: usize,
    prev_snapshot_time: Option<i64>,
    comparison_exclusions: usize,
    dup_min_idx: usize,
    dup_scope: Option<u32>,
    dup_groups: Vec<DuplicateGroup>,
    expanded_dupes: HashSet<usize>,
    dup_limit: usize,
}

impl SavedView {
    fn new(scan: &PreparedScan) -> Self {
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

    fn swap_with(&mut self, app: &mut SpaceCleanerApp) {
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
    fn inherit_preferences(&mut self, old: Self, previous: &Tree, tree: &Tree) {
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

    fn compare_snapshot(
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
    fn prepare(mut scan: PreparedScan, elevated: bool) -> Self {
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
    fn accept(self, tx: Sender<AsyncAiMsg>) -> CachedScope {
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
    fn finish_background(&mut self, scan: CompletedScan, tx: Sender<AsyncAiMsg>) {
        if self.timestamp(&scan.entry.scan.tree.root_path).is_some() {
            return;
        }
        self.remember(scan.accept(tx));
    }

    fn take(&mut self, path: &Path) -> Option<CachedScope> {
        let idx = self
            .recent
            .iter()
            .position(|s| same_scope(&s.scan.tree.root_path, path))?;
        self.recent.remove(idx)
    }
    fn remember(&mut self, entry: CachedScope) {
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

    fn remaining_slots(sizes: impl Iterator<Item = usize>) -> usize {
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

impl SpaceCleanerApp {
    pub(super) fn update_timeline(
        &mut self,
        tree: std::sync::Weak<Tree>,
        result: Result<Vec<space_ai::timeline::Sample>, String>,
    ) {
        let Some(tree) = tree.upgrade() else {
            return;
        };
        let Some(scan) = self
            .scans
            .current
            .iter_mut()
            .chain(self.scans.recent.iter_mut().map(|s| &mut s.scan))
            .find(|s| Arc::ptr_eq(&s.tree, &tree))
        else {
            return;
        };
        match result {
            Ok(mut rows) => {
                // Multiple scans can finish within the same second. The
                // visible point always represents the actual installed scan.
                rows.retain(|s| s.time < scan.finished);
                rows.extend(scan.timeline.last().cloned());
                scan.timeline = Arc::new(rows);
            }
            Err(e) => scan.history_error = Some(e),
        }
        if self
            .tree
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &tree))
        {
            self.trends.rows = scan.timeline.clone();
            self.trends.history_error = scan.history_error.clone();
        }
    }
    pub(super) fn poll_background_tasks(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = self.cleanup_busy;
        if self
            .toast_until
            .is_some_and(|until| std::time::Instant::now() >= until)
        {
            self.toast_until = None;
            changed = true;
        }

        if let Some(scan) = &self.background_scan {
            match scan.rx.try_recv() {
                Ok(Ok(prepared)) => {
                    let cancelled = scan.progress.cancel.load(Relaxed);
                    self.background_scan = None;
                    if !cancelled {
                        self.scans
                            .finish_background(prepared, self.async_tx.clone());
                    }
                    changed = true;
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.background_scan = None;
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(scan) = &self.active_scan {
            match scan.rx.try_recv() {
                Ok(result) => {
                    let elapsed = scan.started.elapsed().as_secs_f32();
                    let target = scan.target.clone();
                    let analyze = scan.analyze;
                    let plan_question = scan.plan_question.clone();
                    let cancelled = scan.progress.cancel.load(Relaxed);
                    self.active_scan = None;
                    if cancelled {
                        self.set_notice("已停止扫描，已丢弃未完成的结果");
                    } else if let Err(err) = result {
                        self.set_notice(err);
                    } else if let Ok(prepared) = result {
                        self.install_tree(prepared.accept(self.async_tx.clone()), false);
                        let mode_tag = if self.last_used_mft {
                            "NTFS MFT"
                        } else {
                            "并行遍历"
                        };
                        self.status_notice = Some(format!(
                            "{} · {} 个文件 · {mode_tag} · {elapsed:.2}s{}",
                            target.display(),
                            space_core::model::format_count(
                                self.full_values.as_ref().unwrap().files[self.view_root as usize]
                                    .into()
                            ),
                            if self.scan_errors.total == 0 {
                                String::new()
                            } else {
                                format!(" · {}", self.scan_errors)
                            }
                        ));
                        self.toast_until = None;
                        if let Some(question) = plan_question {
                            self.local_message(&question, true);
                        } else if analyze {
                            self.analyze(self.tree.as_ref().unwrap().root, false);
                        }
                    }
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    changed = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active_scan = None;
                    self.set_notice("扫描线程意外退出");
                    changed = true;
                }
            }
        }

        if let Some(dupes) = &self.active_dupes {
            match dupes.rx.try_recv() {
                Ok((groups, guards)) => {
                    self.duplicate_guards.extend(guards);
                    self.dup_scope = Some(dupes.scope);
                    let elapsed = dupes.started.elapsed().as_secs_f32();
                    self.dup_limit = 25;
                    let unreadable = dupes.progress.unreadable.load(Relaxed);
                    self.expanded_dupes.clear();
                    self.active_dupes = None;
                    let total_wasted: u64 = groups.iter().map(|g| g.wasted_bytes()).sum();
                    self.set_notice(format!(
                        "查重完成 · {elapsed:.1} 秒 · {} 组，最多可节省 {} · 跳过 {unreadable} 项",
                        groups.len(),
                        format_bytes(total_wasted)
                    ));
                    self.dup_groups = groups;
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    changed = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active_dupes = None;
                    changed = true;
                }
            }
        }

        while let Ok(msg) = self.async_rx.try_recv() {
            self.handle_async_ai_msg(msg, cx);
            changed = true;
        }
        if self.ai_progress.is_some() {
            changed = true;
        }

        changed
    }

    fn install_tree(&mut self, entry: CachedScope, restored: bool) {
        let CachedScope { scan, mut view } = entry;
        let target = scan.tree.root_path.clone();
        let mut previous = self.scans.current.replace(scan.clone());
        let replaced = self.scans.take(&target);
        self.scans.restored = restored;
        self.detach_analysis();
        self.assistant.generation += 1;
        self.explorer.split_drag = None;
        self.show_drives = false;
        self.cancel_dupes();
        self.context_menu = None;
        self.confirmation = None;
        self.hovered_node = None;
        self.last_click = None;
        // The layout and ranking keys are local to a view, as is vals_ver.
        self.treemap_state = Default::default();
        self.ranking_cache = Default::default();
        // An interrupted view never gets cached under a query it didn't finish.
        if self.view_jobs.filtering() {
            self.vals = None;
        }
        self.view_jobs.invalidate();
        self.expanded_ver = self.expanded_ver.wrapping_add(1);

        let old_tree = self.tree.replace(scan.tree.clone());
        if let Some(old) = old_tree
            .as_ref()
            .filter(|t| same_scope(&t.root_path, &target))
        {
            let mut outgoing = SavedView::new(&scan);
            outgoing.swap_with(self);
            view.inherit_preferences(outgoing, old, &scan.tree);
            view.swap_with(self);
        } else {
            if self.active_field == ActiveField::Filter {
                self.active_field = ActiveField::None;
                self.edit = Default::default();
            }
            if let Some(old) = &old_tree {
                let picked: Vec<_> = self
                    .cleanup_items
                    .drain(..)
                    .filter(|i| i.selected)
                    .collect();
                if !picked.is_empty() {
                    self.parked.insert(old.root_path.clone(), picked);
                }
            }
            // The sidebar can also explicitly rescan an inactive drive.
            if let Some(old) = replaced {
                view.inherit_preferences(old.view, &old.scan.tree, &scan.tree);
                retire_scan(old.scan);
            }
            view.swap_with(self);
            if !self.stale_tree
                && let Some(scan) = previous.take()
                && old_tree
                    .as_ref()
                    .is_some_and(|old| Arc::ptr_eq(old, &scan.tree))
            {
                self.scans.remember(CachedScope { scan, view });
            }
            self.cleanup_items = self.parked.remove(&target).unwrap_or_default();
        }
        self.stale_tree = false;
        self.scan_errors = scan.errors;
        self.last_used_mft = scan.mft;
        self.full_values = Some(scan.full);
        let unfinished = self.vals.is_none();
        if unfinished {
            self.vals = Some(scan.visible.clone());
        }
        if (!self.scans.restored || unfinished)
            && (self.explorer.logical
                || self.filter_idx.is_some()
                || !self.applied_query.is_empty())
        {
            self.recompute_values();
        }
        self.refresh_candidates();
        self.persisted.recent_paths.retain(|p| *p != target);
        self.persisted.recent_paths.insert(0, target.clone());
        self.persisted.recent_paths.truncate(5);
        let _ = save_config(&self.persisted);
        self.insights.inventory = Some(scan.inventory);
        self.insights.show_unassigned = false;
        self.insights.installed_limit = 12;
        drop(old_tree);
        if let Some(old) = previous {
            retire_scan(old);
        }
        self.insights.expanded = None;
        self.insights.dialogue = Default::default();
        self.trends
            .install(scan.timeline, scan.history_error, scan.finished);
        if self.tab == MainTab::Cleanup
            && self.cleanup_page == CleanupPage::Recycle
            && !self.recycle.loaded
        {
            self.reload_recycle_bin();
        }
        if !restored
            && let Some(space) = scan.tree.space
            && let Some(drive) = self.drives.iter_mut().find(|d| target.starts_with(&d.root))
        {
            drive.used = space.used;
            drive.total = space.total;
            drive.avail = space.avail;
        }
    }

    pub(crate) fn choose_folder(&self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("扫描此文件夹".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    app.open_scope(path, false);
                    cx.notify();
                });
            }
        })
        .detach();
    }
    pub(crate) fn open_scope(&mut self, target: PathBuf, analyze: bool) {
        self.show_drives = false;
        if analyze && self.ai_progress.is_some() {
            self.assistant.history_open = false;
            self.show_inspector = true;
            self.show_result = true;
            self.set_notice("已有分析进行中，可在右侧停止");
            return;
        }
        if self.cleanup_busy {
            self.set_notice("正在处理文件，请稍后切换");
            return;
        }
        if let Some(scan) = self.active_scan.as_mut()
            && same_scope(&scan.target, &target)
            && !scan.progress.cancel.load(Relaxed)
        {
            scan.analyze |= analyze;
            return;
        }
        if self
            .background_scan
            .as_ref()
            .is_some_and(|s| same_scope(&s.target, &target))
        {
            let mut resumed = self.background_scan.take().unwrap();
            self.park_scan();
            resumed.analyze = analyze;
            self.active_scan = Some(resumed);
            return;
        }
        let returning = self.active_scan.is_some();
        self.park_scan();
        if !self.stale_tree {
            if let Some(cached) = self.scans.take(&target) {
                self.install_tree(cached, true);
                self.set_notice(format!("已载入 {} 的扫描结果 · F5 刷新", target.display()));
                if analyze {
                    self.analyze(self.tree.as_ref().unwrap().root, false);
                }
                return;
            }
            if let Some(tree) = &self.tree
                && same_scope(&tree.root_path, &target)
            {
                let root = tree.root;
                if analyze {
                    self.analyze(root, false);
                } else if !returning {
                    self.tab = MainTab::Treemap;
                    self.navigate_to(root);
                    self.select_node(root);
                } else {
                    self.set_notice(format!("已返回 {}", target.display()));
                }
                return;
            }
        }
        self.start_scan(target);
        if let Some(scan) = self.active_scan.as_mut() {
            scan.analyze = analyze;
        }
    }
    // A scan that loses focus may finish in the background. Its channel stays
    // isolated, so a late result cannot replace the currently displayed tree.
    fn park_scan(&mut self) {
        if let Some(mut scan) = self.active_scan.take()
            && !scan.progress.cancel.load(Relaxed)
        {
            // A parked refresh must not overwrite an already browsed workspace.
            if self.scans.timestamp(&scan.target).is_some() {
                scan.progress.cancel.store(true, Relaxed);
                return;
            }
            scan.analyze = false;
            scan.plan_question = None;
            if let Some(prev) = self.background_scan.replace(scan) {
                prev.progress.cancel.store(true, Relaxed);
            }
        }
    }
    pub(crate) fn rescan(&mut self) {
        if let Some(scan) = &self.active_scan {
            self.start_scan(scan.target.clone());
        } else if let Some(tree) = &self.tree {
            self.start_scan(tree.root_path.clone());
        }
    }

    pub(crate) fn start_scan(&mut self, target: PathBuf) {
        if self.cleanup_busy {
            self.set_notice("清理完成后将自动刷新");
            return;
        }
        self.show_drives = false;
        if self
            .background_scan
            .as_ref()
            .is_some_and(|s| same_scope(&s.target, &target))
            && let Some(prev) = self.background_scan.take()
        {
            prev.progress.cancel.store(true, Relaxed);
        }
        self.cancel_dupes();
        self.context_menu = None;
        self.confirmation = None;
        if let Some(prev) = self.active_scan.take() {
            prev.progress.cancel.store(true, Relaxed);
        }
        let progress = Arc::new(ScanProgress::default());
        let p_clone = progress.clone();
        let path_clone = target.clone();
        let prefer_mft = self.prefer_mft;
        let elevated = self.elevated;
        let (tx, rx) = mpsc::channel();
        let spawn_res = std::thread::Builder::new()
            .name("spacecleaner-scan".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let res = scan_path_with_options(&path_clone, prefer_mft, p_clone.clone());
                let result = if res.cancelled || p_clone.cancel.load(Relaxed) {
                    Err("已停止扫描".into())
                } else if let Some(raw) = res.root {
                    let prepared = PreparedScan::build(
                        Arc::new(Tree::from_scan_with_hint(
                            raw,
                            path_clone,
                            (p_clone.files.load(Relaxed) + p_clone.dirs.load(Relaxed)) as usize,
                        )),
                        p_clone.read_errors(),
                        res.used_mft,
                    );
                    if p_clone.cancel.load(Relaxed) {
                        Err("已停止扫描".into())
                    } else {
                        Ok(CompletedScan::prepare(prepared, elevated))
                    }
                } else {
                    Err(res.error.unwrap_or_else(|| "未获取到扫描结果".into()))
                };
                let _ = tx.send(result);
            });
        if let Err(e) = spawn_res {
            self.set_notice(format!("启动扫描线程失败：{e}"));
            return;
        }
        self.active_scan = Some(ActiveScan {
            plan_question: None,
            analyze: false,
            started: std::time::Instant::now(),
            target: target.clone(),
            progress,
            rx,
        });
        self.set_notice(format!("正在扫描 {} ...", target.display()));
    }

    pub(crate) fn cancel_scan(&mut self) {
        if let Some(scan) = &self.active_scan {
            scan.progress.cancel.store(true, Relaxed);
            self.set_notice("正在取消扫描...");
        }
    }

    pub(crate) fn toggle_mft_mode(&mut self) {
        self.prefer_mft = !self.prefer_mft;
        let label = if self.prefer_mft {
            "已切换为 MFT 极速扫描模式（重新扫描整盘生效）"
        } else {
            "已切换为标准并行遍历模式（重新扫描生效）"
        };
        self.set_notice(label);
    }

    pub(crate) fn open_context_menu(&mut self, node_id: u32, pos_x: f32, pos_y: f32) {
        let Some(tree) = &self.tree else { return };
        if (node_id as usize) >= tree.nodes.len() || tree.nodes[node_id as usize].is_pseudo() {
            return;
        }
        self.select_node(node_id);
        self.context_menu = Some(ContextMenuState {
            node_id,
            x: pos_x.max(8.0),
            y: pos_y.max(8.0),
        });
    }

    pub(crate) fn close_context_menu(&mut self) {
        self.context_menu = None;
    }

    pub(crate) fn ctx_open_folder(&mut self, node_id: u32) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id);
            let _ = open_in_explorer(&p);
        }
    }

    pub(crate) fn ctx_open_file(&mut self, node_id: u32) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id);
            if let Err(e) = open_file_default(&p) {
                self.set_notice(format!("打开文件失败：{e}"));
            }
        }
    }

    pub(crate) fn ctx_show_properties(&mut self, node_id: u32) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id);
            if let Err(e) = show_file_properties(&p) {
                self.set_notice(format!("打开属性窗口失败：{e}"));
            }
        }
    }

    pub(crate) fn ctx_copy_path(&mut self, node_id: u32, cx: &mut Context<Self>) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let p = tree.path_of(node_id).to_string_lossy().into_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(p.clone()));
            self.set_notice(format!("已复制路径：{p}"));
        }
    }

    pub(crate) fn start_splitter_drag(&mut self, kind: SplitterKind, ev: &MouseDownEvent) {
        if ev.click_count == 2 {
            self.persisted.panel_widths = None;
            self.save_preferences();
            return;
        }
        let start_width = match kind {
            SplitterKind::Left => self.sidebar_width,
            SplitterKind::Right => self.inspector_width,
        };
        self.context_menu = None;
        self.hovered_node = None;
        self.splitter_drag = Some(SplitterDrag {
            kind,
            start_x: f32::from(ev.position.x),
            start_width,
        });
    }

    pub(super) fn handle_root_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((y, start)) = self.explorer.split_drag {
            self.explorer.split_height = Some(
                (start + y - f32::from(ev.position.y))
                    .clamp(70., (self.viewport.1 - 240.).max(70.)),
            );
            cx.notify();
        } else if let Some(drag) = self.splitter_drag {
            let dx = f32::from(ev.position.x) - drag.start_x;
            match drag.kind {
                SplitterKind::Left => {
                    self.sidebar_width = (drag.start_width + dx).clamp(160.0, 420.0);
                }
                SplitterKind::Right => {
                    self.inspector_width = (drag.start_width - dx).clamp(250.0, 560.0);
                }
            }
            cx.notify();
        }
    }

    pub(super) fn handle_root_mouse_up(
        &mut self,
        _ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.explorer.split_drag = None;
        if self.splitter_drag.take().is_some() {
            self.persisted.panel_widths = Some((self.sidebar_width, self.inspector_width));
            let _ = save_config(&self.persisted);
            cx.notify();
        }
    }

    pub(crate) fn trigger_uac_relaunch(&mut self) {
        if self.elev_busy || self.elevated {
            return;
        }
        let cwd = std::env::current_dir().ok();
        let tx = self.async_tx.clone();
        self.elev_busy = true;
        self.set_notice("正在后台请求 UAC 管理员授权（请留意系统弹窗）...");
        std::thread::spawn(move || {
            let res = relaunch_as_admin(cwd.as_deref()).map_err(|e| e.to_string());
            let _ = tx.send(AsyncAiMsg::ElevationDone(res));
        });
    }

    pub(crate) fn cancel_dupes(&mut self) {
        if let Some(prev) = self.active_dupes.take() {
            prev.progress.cancel.store(true, Relaxed);
            self.set_notice("已停止查重");
        }
    }
    pub(crate) fn start_dupes_scan(&mut self) {
        if self.active_scan.is_some() || self.cleanup_busy || self.stale_tree {
            return;
        }
        let Some(tree) = &self.tree else { return };
        if let Some(prev) = self.active_dupes.take() {
            prev.progress.cancel.store(true, Relaxed);
        }
        let min_bytes = DUP_MIN_PRESETS[self.dup_min_idx].0;
        let tree = tree.clone();
        let root = self.view_root;
        let progress = Arc::new(DupProgress::default());
        progress.collecting.store(true, Relaxed);
        let p2 = progress.clone();
        let blocked = self
            .persisted
            .prefs
            .protected
            .iter()
            .chain(&self.persisted.prefs.ignored)
            .cloned()
            .collect::<Vec<_>>();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let files = collect_filtered(
                &tree,
                space_ai::rules::inspectable_files(&tree, root),
                min_bytes,
                &p2,
                |path| !overlaps(path, &blocked),
            );
            let groups = find_duplicates(files, p2.clone());
            let mut guards = Vec::with_capacity(groups.len());
            for group in &groups {
                if p2.cancel.load(Relaxed) {
                    return;
                }
                let mut paths: Vec<_> = group.nodes.iter().map(|&id| tree.path_of(id)).collect();
                paths.sort_unstable();
                guards.push(paths);
            }
            let _ = tx.send((groups, guards));
        });
        self.active_dupes = Some(ActiveDupes {
            started: std::time::Instant::now(),
            progress,
            rx,
            scope: root,
        });
        self.set_notice("正在比较文件内容…");
    }

    pub(crate) fn select_node(&mut self, id: u32) {
        self.explorer.multi.clear();
        self.explorer.anchor = Some(id);
        self.selected_node = Some(id);
        self.context_menu = None;
    }
    pub(crate) fn locate_node(&mut self, id: u32) {
        if let Some(tree) = &self.tree {
            let n = &tree.nodes[id as usize];
            let dir = if n.is_dir() { id } else { n.parent };
            self.tab = MainTab::Treemap;
            self.navigate_to(dir);
            self.select_node(id);
        }
    }

    pub(crate) fn navigate_to(&mut self, target: u32) {
        let Some(tree) = &self.tree else { return };
        if !tree.nodes[target as usize].is_dir() || target == self.view_root {
            return;
        }
        self.history_back.push(self.view_root);
        self.history_forward.clear();
        self.enter_directory(target);
    }

    fn enter_directory(&mut self, target: u32) {
        self.view_root = target;
        self.select_node(target);
        self.last_click = None;
        self.hovered_node = None;
        self.expanded = Arc::new(HashSet::new());
        self.expanded_ver += 1;
        self.explorer.group = None;
        self.explorer.collapsed = Default::default();
    }

    pub(crate) fn navigate_up(&mut self) {
        let Some(tree) = &self.tree else { return };
        let parent = tree.nodes[self.view_root as usize].parent;
        if parent != space_core::model::NONE {
            self.navigate_to(parent);
        }
    }

    pub(crate) fn open_parent(&mut self) {
        let Some(tree) = &self.tree else { return };
        if self.active_scan.is_some() || self.tab == MainTab::Cleanup {
            return;
        }
        if self.view_root != tree.root {
            self.navigate_up();
        } else if let Some(parent) = tree.root_path.parent() {
            self.open_scope(parent.to_owned(), false);
        } else {
            self.show_drives = true;
        }
    }

    pub(crate) fn navigate_back(&mut self) {
        if let Some(prev) = self.history_back.pop() {
            self.history_forward.push(self.view_root);
            self.enter_directory(prev);
        }
    }
    pub(crate) fn navigate_forward(&mut self) {
        if let Some(id) = self.history_forward.pop() {
            self.history_back.push(self.view_root);
            self.enter_directory(id);
        }
    }

    pub(crate) fn handle_canvas_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let st = self.treemap_state.borrow();
        let lx: f32 = f32::from(ev.position.x) - st.origin_x;
        let ly: f32 = f32::from(ev.position.y) - st.origin_y;
        let hit = hit_test(&st.items, lx, ly).map(|it| it.node);
        if hit != self.hovered_node {
            self.hovered_node = hit;
            cx.notify();
        }
    }

    pub(crate) fn handle_canvas_click(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        self.active_field = ActiveField::None;
        let hit_item = {
            let st = self.treemap_state.borrow();
            let lx: f32 = f32::from(ev.position.x) - st.origin_x;
            let ly: f32 = f32::from(ev.position.y) - st.origin_y;
            hit_test(&st.items, lx, ly).copied()
        };
        let Some(item) = hit_item else { return };
        if item.kind == space_core::layout::ItemKind::Group {
            self.explorer.mode = explorer::Mode::Mixed;
            self.explorer.group = Some((item.node, item.count as usize));
            self.explorer.multi.clear();
            self.last_click = None;
            cx.notify();
            return;
        }

        if ev.button == MouseButton::Right {
            self.open_context_menu(
                item.node,
                f32::from(ev.position.x),
                f32::from(ev.position.y),
            );
            cx.notify();
            return;
        }

        if ev.button != MouseButton::Left {
            return;
        }
        self.context_menu = None;

        let now = std::time::Instant::now();
        let is_double = self
            .last_click
            .map(|(n, t)| n == item.node && now.duration_since(t) < Duration::from_millis(360))
            .unwrap_or(false);
        self.last_click = Some((item.node, now));
        self.pick(item.node, ev.modifiers.control, ev.modifiers.shift);

        if is_double && !ev.modifiers.control && !ev.modifiers.shift {
            self.last_click = None;
            if let Some(tree) = &self.tree {
                let node = &tree.nodes[item.node as usize];
                if node.is_dir() {
                    self.navigate_to(item.node);
                } else if !node.is_pseudo() {
                    self.ctx_open_folder(item.node);
                }
            }
        }
        cx.notify();
    }
    pub(crate) fn toggle_expand(&mut self, id: u32) {
        let is_open = self
            .treemap_state
            .borrow()
            .items
            .iter()
            .any(|it| it.node == id && it.kind == space_core::layout::ItemKind::DirOpen);
        if is_open {
            Arc::make_mut(&mut self.expanded).remove(&id);
            Arc::make_mut(&mut self.explorer.collapsed).insert(id);
        } else {
            Arc::make_mut(&mut self.explorer.collapsed).remove(&id);
            Arc::make_mut(&mut self.expanded).insert(id);
        }
        self.expanded_ver += 1;
    }

    pub(crate) fn handle_canvas_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        if !ev.modifiers.control {
            return;
        }
        let delta_y: f32 = match ev.delta {
            gpui::ScrollDelta::Lines(p) => p.y,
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
