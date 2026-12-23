//! Select a small, question-specific context from the current scan.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Focus {
    Overview,
    Growth,
    Cleanup,
    Files,
    Software,
    Plan,
}

impl Focus {
    pub(super) fn from(report: &Report) -> Self {
        if report.goal > 0 {
            return Self::Plan;
        }
        let q = report.question.to_lowercase();
        let asks = |words: &[&str]| words.iter().any(|word| q.contains(word));
        if asks(&[
            "增长", "变大", "新增", "变化", "涨了", "增量", "growth", "grew",
        ]) {
            Self::Growth
        } else if asks(&["大文件", "最大文件", "largest file"]) {
            Self::Files
        } else if asks(&["哪些软件", "哪个软件", "软件占用", "应用占用", "哪些应用"])
        {
            Self::Software
        } else if asks(&["清理", "释放", "缓存", "腾出", "能删", "cleanup", "cache"]) {
            Self::Cleanup
        } else {
            Self::Overview
        }
    }
}

/// Include only the software asked about, or the largest few for an overview.
/// Omit an entire aggregate if one of its roots contains private data.
pub(super) fn software_rows(
    tree: &Tree,
    vals: &Values,
    id: u32,
    report: &Report,
    blocked: &[PathBuf],
) -> Vec<Value> {
    let question = report.question.to_lowercase();
    let all = Focus::from(report) == Focus::Software;
    space_ai::knowledge::summarize(tree, vals, id)
        .into_iter()
        .filter(|app| {
            let name = app.software.to_lowercase();
            (all || question.contains(&name)
                || name
                    .split_whitespace()
                    .any(|part| part.len() >= 3 && question.contains(part)))
                && app.roots.iter().all(|&node| {
                    let path = tree.path_of(node);
                    check_hard_redline(&path).is_none() && !overlaps(&path, blocked)
                })
        })
        .take(5)
        .map(|app| json!([app.software, app.bytes, app.low_risk_bytes]))
        .collect()
}

pub(super) fn select_growth(
    changes: &[FolderChange],
    root: &Path,
    scope: &Path,
) -> Vec<FolderChange> {
    let mut selected = Vec::<PathBuf>::new();
    changes
        .iter()
        .filter(|c| {
            if c.delta_bytes <= 0 || c.node_id.is_none() {
                return false;
            }
            let path = root.join(&c.rel_path);
            if !path.starts_with(scope)
                || path == scope
                || check_hard_redline(&path).is_some()
                || selected
                    .iter()
                    .any(|other| other.starts_with(&path) || path.starts_with(other))
            {
                return false;
            }
            selected.push(path);
            true
        })
        .take(6)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn growth_does_not_double_count_or_mix_scopes() {
        let changes = [
            ("apps", 100),
            ("apps/log", 80),
            ("apps2", 30),
            ("data", -10),
        ]
        .into_iter()
        .map(|(path, delta)| FolderChange {
            rel_path: path.into(),
            node_id: Some(1),
            now_bytes: 200,
            before_bytes: (200 - delta) as u64,
            delta_bytes: delta,
        })
        .collect::<Vec<_>>();
        let root = Path::new(r"D:\scan");
        let rows = select_growth(&changes, root, root);
        assert_eq!(rows.iter().map(|c| c.delta_bytes).sum::<i64>(), 130);
        assert_eq!(
            select_growth(&changes, root, &root.join("apps"))[0].rel_path,
            "apps/log"
        );
    }
}
