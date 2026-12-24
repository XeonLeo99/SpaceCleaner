use crate::rules::{QuickScanReport, check_hard_redline, classify_path, quick_scan_subtree};
use serde::{Deserialize, Serialize};
use space_core::history::FolderChange;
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
    pub recent_growth: Vec<FolderChange>,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeQuestionContext {
    pub path: String,
    pub is_dir: bool,
    pub bytes: u64,
    pub files: u64,
    pub redline_reason: Option<String>,
    pub rule_hint: Option<String>,
    pub top_children: Vec<SummaryEntry>,
    pub quick_rules: QuickScanReport,
}

/// Builds a compact, token-budgeted disk summary directly from the in-memory Arena tree.
pub fn build_ai_summary(
    tree: &Tree,
    vals: &Values,
    focus_root: u32,
    min_rule_bytes: u64,
    max_dirs: usize,
    max_files: usize,
    recent_growth: Vec<FolderChange>,
) -> AiDiskSummary {
    let quick_rules = quick_scan_subtree(tree, vals, focus_root, min_rule_bytes);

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
        scanned_files: vals.files[focus_root as usize].into(),
        quick_rules,
        top_dirs,
        top_files,
        recent_growth: recent_growth
            .into_iter()
            .filter(|ch| {
                focus_root == tree.root
                    || ch
                        .node_id
                        .is_some_and(|id| tree.path_of(id).starts_with(tree.path_of(focus_root)))
            })
            .take(12)
            .collect(),
    }
}

/// Builds a minimal context (~200-400 tokens) for "Click -> Ask AI what this is / safe to delete?".
pub fn build_node_question_context(
    tree: &Tree,
    vals: &Values,
    node_id: u32,
) -> NodeQuestionContext {
    let node = &tree.nodes[node_id as usize];
    let p = tree.path_of(node_id);
    let redline_reason = check_hard_redline(&p).map(|s| s.to_string());
    let rule_hint = classify_path(&p).map(|r| format!("{}（{}）", r.title, r.side_effect));

    let mut kids: Vec<(u32, u64)> = node
        .children
        .iter()
        .copied()
        .map(|c| (c, vals.size[c as usize]))
        .filter(|&(_, s)| s > 0)
        .collect();
    kids.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    kids.truncate(10);

    let top_children = kids
        .into_iter()
        .map(|(c, bytes)| {
            let cp = tree.path_of(c);
            SummaryEntry {
                path: cp.to_string_lossy().into_owned(),
                bytes,
                redline: check_hard_redline(&cp).is_some(),
            }
        })
        .collect();

    let mut quick_rules = quick_scan_subtree(tree, vals, node_id, 1024 * 1024);
    for tier in [
        &mut quick_rules.tier0,
        &mut quick_rules.tier1,
        &mut quick_rules.tier2,
    ] {
        tier.truncate(10);
    }
    NodeQuestionContext {
        quick_rules,
        path: p.to_string_lossy().into_owned(),
        is_dir: node.is_dir(),
        bytes: vals.size[node_id as usize],
        files: vals.files[node_id as usize].into(),
        redline_reason,
        rule_hint,
        top_children,
    }
}
