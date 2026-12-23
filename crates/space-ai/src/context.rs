use crate::rules::{QuickScanReport, check_hard_redline, quick_scan_tree};
use serde::{Deserialize, Serialize};
use space_core::model::{FsSpace, SizeMode, Tree, Values};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SummaryEntry {
    pub path: String,
    pub bytes: u64,
    pub redline: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiDiskSummary {
    pub root_path: String,
    pub filesystem: Option<FsSpace>,
    pub scanned_bytes: u64,
    pub scanned_files: u64,
    pub quick_rules: QuickScanReport,
    pub top_dirs: Vec<SummaryEntry>,
    pub top_files: Vec<SummaryEntry>,
}

impl AiDiskSummary {
    pub fn to_compact_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn estimated_prompt_tokens(&self) -> u64 {
        let len = self.to_compact_json().len();
        ((len as f64) / 3.6).ceil() as u64
    }
}

/// Builds a compact, token-budgeted disk summary directly from the in-memory Arena tree.
/// Includes both largest directories and largest single files so GB-sized dumps/models are visible.
pub fn build_ai_summary(
    tree: &Tree,
    vals: &Values,
    focus_root: u32,
    min_rule_bytes: u64,
    max_dirs: usize,
    max_files: usize,
) -> AiDiskSummary {
    let quick_rules = quick_scan_tree(tree, vals, min_rule_bytes);

    let top_dirs = tree
        .top_largest_dirs(focus_root, vals, 10 * 1024 * 1024, max_dirs)
        .into_iter()
        .map(|(id, bytes)| {
            let p = tree.path_of(id);
            let redline = check_hard_redline(&p).is_some();
            SummaryEntry {
                path: p.to_string_lossy().into_owned(),
                bytes,
                redline,
            }
        })
        .collect();

    let top_files = tree
        .top_largest_files(focus_root, SizeMode::OnDisk, max_files)
        .into_iter()
        .map(|(id, bytes)| {
            let p = tree.path_of(id);
            let redline = check_hard_redline(&p).is_some();
            SummaryEntry {
                path: p.to_string_lossy().into_owned(),
                bytes,
                redline,
            }
        })
        .collect();

    AiDiskSummary {
        root_path: tree.path_of(focus_root).to_string_lossy().into_owned(),
        filesystem: tree.space,
        scanned_bytes: vals.size[focus_root as usize],
        scanned_files: vals.files[focus_root as usize],
        quick_rules,
        top_dirs,
        top_files,
    }
}
