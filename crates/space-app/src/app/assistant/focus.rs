//! Select a small, question-specific context from the current scan.
use super::*;

pub(super) fn needs_diagnosis(question: &str) -> bool {
    [
        "能删",
        "可以删",
        "能清理",
        "可以清理",
        "怎么清理",
        "哪些缓存",
        "为什么占用",
        "为什么增长",
        "增长原因",
        "为什么变大",
        "空间诊断",
        "分析占用",
        "怎么腾",
        "清理建议",
        "清理哪些",
        "能清哪些",
        "能清多少",
        "能释放多少",
        "清理项",
        "清一下",
        "清理一下",
        "帮我清理",
        "清理空间",
        "清缓存",
        "删哪些",
        "哪些能清",
        "哪些可以清",
        "能不能删",
        "可删",
        "能不能清",
        "释放空间",
        "清垃圾",
        "垃圾文件",
        "找出大文件",
        "可以清除",
        "可清除",
        "哪些能移除",
        "哪些可以移除",
        "可清理",
        "清理缓存",
        "可以回收",
        "怎么处理",
        "能不能移",
        "能移动",
        "软链接",
        "迁到",
    ]
    .iter()
    .any(|term| question.contains(term))
        || (question.contains("为什么")
            && ["增长", "变大", "涨了"]
                .iter()
                .any(|term| question.contains(term)))
}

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
    let mut rows: Vec<_> = changes
        .iter()
        .filter(|c| {
            if c.delta_bytes <= 0 || c.node_id.is_none() {
                return false;
            }
            let path = root.join(&c.rel_path);
            if !path.starts_with(scope)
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
        .collect();
    // Follow the dominant growth chain rather than stopping at Users or
    // AppData. Only substitute a descendant with the same measured increase.
    for row in &mut rows {
        let parent = Path::new(&row.rel_path);
        if let Some(child) = changes
            .iter()
            .filter(|c| {
                c.node_id.is_some()
                    && c.delta_bytes == row.delta_bytes
                    && Path::new(&c.rel_path).starts_with(parent)
                    && check_hard_redline(&root.join(&c.rel_path)).is_none()
            })
            .max_by_key(|c| c.rel_path.len())
        {
            *row = child.clone();
        }
    }
    rows
}

/// Extract meaningful path, tool, or folder keywords from a user's question
/// so follow-ups and free-form Q&A match actual scanned items instead of guessing.
pub(super) fn query_tokens(question: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut push = |tok: String| {
        if !tokens.contains(&tok) {
            tokens.push(tok);
        }
    };

    // 1. ASCII identifiers (tool names, folder names, extensions, versions)
    let mut cur = String::new();
    for ch in question.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            cur.push(ch.to_ascii_lowercase());
        } else if !cur.is_empty() {
            let trimmed = cur.trim_matches(|c| c == '.' || c == '-').to_owned();
            if trimmed.len() >= 2 && !matches!(trimmed.as_str(), "mb" | "gb" | "kb" | "tb" | "ok") {
                push(trimmed);
            }
            cur.clear();
        }
    }
    if !cur.is_empty() {
        let trimmed = cur.trim_matches(|c| c == '.' || c == '-').to_owned();
        if trimmed.len() >= 2 && !matches!(trimmed.as_str(), "mb" | "gb" | "kb" | "tb" | "ok") {
            push(trimmed);
        }
    }

    // 2. Non-ASCII phrases stripped of conversational Chinese fillers
    let mut cleaned = String::with_capacity(question.len());
    for ch in question.chars() {
        if ch.is_ascii()
            || matches!(
                ch,
                '？' | '。'
                    | '，'
                    | '、'
                    | '：'
                    | '；'
                    | '！'
                    | '（'
                    | '）'
                    | '【'
                    | '】'
                    | '“'
                    | '”'
            )
        {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    for phrase in [
        "是什么",
        "为什么",
        "能不能",
        "文件夹",
        "是啥",
        "怎么",
        "哪些",
        "可以",
        "应该",
        "这些",
        "那个",
        "这个",
        "一下",
        "帮我",
        "看看",
        "请问",
        "关于",
        "里面",
        "占用",
        "清理",
        "删除",
        "目录",
        "文件",
        "磁盘",
        "东西",
        "能删",
        "可删",
        "啥",
        "呢",
        "吗",
        "啊",
        "的",
        "了",
    ] {
        cleaned = cleaned.replace(phrase, " ");
    }
    for part in cleaned.split_whitespace() {
        if part.chars().count() >= 2 {
            push(part.to_owned());
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn equal_growth_is_traced_to_the_specific_directory() {
        let rows = ["Users", "Users/A", "Users/A/CrashDumps", "other"]
            .into_iter()
            .enumerate()
            .map(|(index, path)| FolderChange {
                rel_path: path.into(),
                node_id: Some(index as u32 + 1),
                now_bytes: 80,
                before_bytes: 20,
                delta_bytes: 60,
            })
            .collect::<Vec<_>>();
        let root = Path::new(r"D:\");
        let selected = select_growth(&rows, root, root);
        assert_eq!(
            selected
                .iter()
                .map(|r| r.rel_path.as_str())
                .collect::<Vec<_>>(),
            ["Users/A/CrashDumps", "other"]
        );
        assert!(needs_diagnosis("为什么这个目录增长这么多？"));
        assert!(needs_diagnosis("这几个哪些能删？"));
        assert!(!needs_diagnosis("备份在哪里？"));
        assert_eq!(query_tokens("gradle是啥"), ["gradle"]);
        assert_eq!(
            query_tokens(r"D:\cash\.actua-tools\gradle是什么"),
            ["cash", "actua-tools", "gradle"]
        );
        assert!(query_tokens("微信占用为什么这么大").contains(&"微信".to_owned()));
    }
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
        let scoped = select_growth(&changes, root, &root.join("apps"));
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].rel_path, "apps");
    }
}
