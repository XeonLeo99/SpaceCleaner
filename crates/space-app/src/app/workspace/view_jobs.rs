//! Bounded foreground work and coalesced background jobs for the browser.
use super::*;

pub(crate) struct Ranking {
    key: (u64, u32, usize, bool),
    pub(crate) count: usize,
    pub(crate) rows: Vec<(u32, u64)>,
}

#[derive(Default)]
pub(crate) struct ViewJobs {
    revision: u64,
    pending: Option<(Filter, SizeMode)>,
    running: bool,
    filtering: bool,
}

impl ViewJobs {
    pub(crate) fn filtering(&self) -> bool {
        self.filtering
    }
    pub(super) fn invalidate(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.pending = None;
        self.filtering = false;
    }
}

impl SpaceCleanerApp {
    pub(crate) fn apply_filter(&mut self, preset: Option<usize>) {
        if preset.is_some() {
            self.filter_input.clear();
        }
        if let Some(e) = Filter::parse(&self.filter_input, now_unix_secs()).error {
            self.set_notice(e);
            return;
        }
        self.filter_idx = preset;
        self.applied_query = self.filter_input.clone();
        self.recompute_values();
    }
    pub(crate) fn recompute_values(&mut self) {
        let active_query = if !self.applied_query.trim().is_empty() {
            self.applied_query.as_str()
        } else if let Some(i) = self.filter_idx {
            PRESET_FILTERS[i].query
        } else {
            ""
        };
        let filter = if active_query.is_empty() {
            Filter::default()
        } else {
            Filter::parse(active_query, now_unix_secs())
        };
        let Some(tree) = &self.tree else { return };
        // Free space is shown on the drive card, never as a weighted map tile.
        let mode = if self.explorer.logical {
            SizeMode::Apparent
        } else {
            SizeMode::OnDisk
        };
        self.view_jobs.invalidate();
        self.explorer.group = None;
        self.explorer.multi.clear();
        self.rank_limit = 50;
        self.ranking_cache = None;
        self.vals_ver = self.vals_ver.wrapping_add(1);
        if !filter.is_active()
            && !self.explorer.logical
            && let Some(scan) = &self.scans.current
            && Arc::ptr_eq(tree, &scan.tree)
        {
            self.vals = Some(scan.visible.clone());
            return;
        }
        if tree.nodes.len() < 50_000 {
            self.vals = Some(Arc::new(tree.compute_values(
                mode,
                &filter,
                false,
                !self.explorer.logical,
            )));
        } else {
            self.view_jobs.pending = Some((filter, mode));
            self.view_jobs.filtering = true;
        }
    }
    // At most one large view calculation per window. Edits made while it runs
    // replace the queued request; a stale computation cannot publish its IDs.
    pub(crate) fn prepare_view(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let revision = self.view_jobs.revision;
        if !self.view_jobs.running
            && let Some((filter, mode)) = self.view_jobs.pending.take()
        {
            self.view_jobs.running = true;
            cx.spawn(async move |this, cx| {
                let values = cx
                    .background_executor()
                    .spawn(async move {
                        Arc::new(tree.compute_values(
                            mode,
                            &filter,
                            false,
                            mode == SizeMode::OnDisk,
                        ))
                    })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    app.view_jobs.running = false;
                    if app.view_jobs.revision == revision {
                        app.vals = Some(values);
                        app.view_jobs.filtering = false;
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        if self.tab != MainTab::Ranking || self.view_jobs.filtering {
            return;
        }
        let key = (
            self.vals_ver,
            self.view_root,
            self.rank_limit,
            self.rank_desc,
        );
        if self.ranking_cache.as_ref().is_some_and(|r| r.key == key) {
            return;
        }
        self.ranking_cache = None;
        if self.view_jobs.running {
            return;
        }
        let Some(vals) = self.vals.clone() else {
            return;
        };
        let (_, root, limit, descending) = key;
        let small = tree.subtree(root).len() < 100_000;
        let compute = move || {
            let (count, rows) = tree.ranked_files(root, &vals, limit, descending);
            Ranking { key, count, rows }
        };
        if small {
            self.ranking_cache = Some(compute());
            return;
        }
        self.view_jobs.running = true;
        cx.spawn(async move |this, cx| {
            let ranking = cx
                .background_executor()
                .spawn(async move { compute() })
                .await;
            let _ = this.update(cx, |a, cx| {
                a.view_jobs.running = false;
                if revision == a.view_jobs.revision
                    && key == (a.vals_ver, a.view_root, a.rank_limit, a.rank_desc)
                {
                    a.ranking_cache = Some(ranking);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
