//! The system bin spans all drives. Its rows are never scan node IDs or AI input.
use super::*;

#[derive(Default)]
pub(crate) struct RecycleState {
    pub entries: Vec<RecycleEntry>,
    pub loading: bool,
    pub working: bool,
    pub error: Option<String>,
    pub feedback: Option<(bool, String)>,
    pub skipped: usize,
    pub by_size: bool,
    pub limit: usize,
    pub epoch: u64,
    pub loaded: bool,
}

impl RecycleState {
    pub(super) fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.entries = Vec::new();
        self.loading = false;
        self.loaded = false;
        self.feedback = None;
        self.error = None;
        self.skipped = 0;
    }
    pub(crate) fn sort(&mut self, by_size: bool) {
        self.epoch = self.epoch.wrapping_add(1);
        self.by_size = by_size;
        self.limit = 40;
        if by_size {
            self.entries
                .sort_by_key(|e| std::cmp::Reverse((e.size, e.deleted_secs)));
        } else {
            self.entries
                .sort_by_key(|e| std::cmp::Reverse(e.deleted_secs));
        }
    }
    pub(super) fn install(
        &mut self,
        epoch: u64,
        result: Result<(Vec<RecycleEntry>, usize), String>,
    ) {
        if epoch != self.epoch || !self.loading {
            return;
        }
        self.loading = false;
        self.loaded = true;
        match result {
            Ok((entries, skipped)) => {
                self.entries = entries;
                self.skipped = skipped;
                self.sort(self.by_size);
            }
            Err(e) => self.error = Some(e),
        }
    }
}

impl SpaceCleanerApp {
    pub(crate) fn reload_recycle_bin(&mut self) {
        if self.recycle.loading || self.cleanup_busy || self.confirmation.is_some() {
            return;
        }
        self.recycle.loading = true;
        self.recycle.entries = Vec::new();
        self.recycle.error = None;
        self.recycle.epoch = self.recycle.epoch.wrapping_add(1);
        let epoch = self.recycle.epoch;
        let tx = self.async_tx.clone();
        std::thread::spawn(move || {
            let result = space_ai::cleaner::list_recycle_bin().map_err(|e| format!("{e:#}"));
            let _ = tx.send(AsyncAiMsg::RecycleListed(epoch, result));
        });
    }
    pub(crate) fn recycle_protected(&self, entry: &RecycleEntry, permanent: bool) -> bool {
        let p = std::path::Path::new(&entry.original_path);
        !p.is_absolute()
            || overlaps(p, &self.persisted.prefs.protected)
            || (permanent && overlaps(p, &self.persisted.prefs.ignored))
    }
    pub(crate) fn review_recycle(&mut self, idx: usize, epoch: u64, permanent: bool) {
        if self.cleanup_busy
            || self.active_scan.is_some()
            || self.recycle.loading
            || self.recycle.epoch != epoch
            || self.confirmation.is_some()
        {
            return;
        }
        let Some(entry) = self.recycle.entries.get(idx) else {
            return;
        };
        if self.recycle_protected(entry, permanent) {
            self.set_notice("原路径受保护或未知，已跳过");
            return;
        }
        self.confirmation = Some(Confirmation::Recycle {
            entry: entry.clone(),
            permanent,
        });
    }
    pub(super) fn finish_recycle(
        &mut self,
        result: Result<(), String>,
        entry: RecycleEntry,
        permanent: bool,
        drives: Vec<DriveInfo>,
        delta: Option<i128>,
    ) {
        self.cleanup_busy = false;
        self.close_pending = false;
        self.recycle.working = false;
        self.drives = drives;
        let _ =
            std::fs::remove_file(space_core::elevation::app_data_dir().join("operation.pending"));
        let ok = result.is_ok();
        let msg = match result {
            Ok(()) if permanent => {
                let change = match delta {
                    Some(n) if n > 0 => format!(" · 期间可用空间增加 {}", format_bytes(n as u64)),
                    Some(_) => " · 暂未测到可用空间增加".to_string(),
                    None => String::new(),
                };
                format!("已彻底删除：{}{change}", entry.name)
            }
            Ok(()) => format!("已还原：{}", entry.name),
            Err(err) => format!("未能确认操作完成：{err}"),
        };
        self.recycle.invalidate();
        self.recycle.feedback = Some((ok, msg.clone()));
        self.scans.clear_inactive();
        if let Some(scan) = self.background_scan.take() {
            scan.progress.cancel.store(true, Relaxed);
        }
        if !self.quit_when_done {
            self.reload_recycle_bin();
            if !permanent
                && self
                    .tree
                    .as_ref()
                    .is_some_and(|tree| overlaps(&tree.root_path, &[entry.original_path.into()]))
            {
                self.stale_tree = true;
                self.rescan();
            }
        }
        self.set_notice(msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(id: &str, size: Option<u64>, time: i64) -> RecycleEntry {
        RecycleEntry {
            id: id.into(),
            name: "same.zip".into(),
            original_path: r"D:\download\same.zip".into(),
            size,
            deleted_secs: Some(time),
        }
    }
    #[test]
    fn stale_list_and_old_row_actions_cannot_target_a_newer_copy() {
        let mut state = RecycleState {
            loading: true,
            ..Default::default()
        };
        state.invalidate();
        state.loading = true;
        state.install(0, Ok((vec![entry("stale", None, 3)], 0)));
        assert!(state.loading && state.entries.is_empty());
        state.install(
            state.epoch,
            Ok((
                vec![entry("older", Some(123), 1), entry("newer", None, 2)],
                1,
            )),
        );
        assert_eq!(state.entries[0].id, "newer");
        assert_eq!(state.skipped, 1);
        let epoch = state.epoch;
        state.sort(true);
        assert_eq!(state.entries[0].id, "older");
        assert_ne!(epoch, state.epoch);
    }
}
