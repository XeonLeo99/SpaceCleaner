//! Local prompt composition, privacy aliases and response allowlisting. No network I/O.
use super::*;
use space_ai::client::{chat_prompt_with, system_prompt_with};

fn alias_paths(
    data: &mut Value,
    paths: &mut BTreeMap<String, String>,
    share: bool,
    blocked: &[PathBuf],
) {
    match data {
        Value::Object(fields) => {
            for (key, value) in fields {
                if matches!(key.as_str(), "path" | "root_path")
                    && let Some(raw) = value.as_str()
                {
                    let p = Path::new(raw);
                    if check_hard_redline(p).is_some()
                        || p.ancestors().any(|a| {
                            blocked
                                .iter()
                                .any(|b| a.as_os_str().eq_ignore_ascii_case(b.as_os_str()))
                        })
                    {
                        *value = json!("[受保护]");
                        continue;
                    }
                    let replacement = if share {
                        raw.to_owned()
                    } else if let Some((existing, _)) =
                        paths.iter().find(|(_, v)| v.as_str() == raw)
                    {
                        existing.clone()
                    } else {
                        let leaf = p.file_name().and_then(|v| v.to_str()).unwrap_or("磁盘");
                        let name = if p.parent().is_some_and(|q| {
                            q.file_name()
                                .is_some_and(|s| s.eq_ignore_ascii_case("Users"))
                        }) || leaf.contains('@')
                        {
                            "用户"
                        } else {
                            leaf
                        };
                        format!("P{:03}/{name}", paths.len() + 1)
                    };
                    paths.insert(replacement.clone(), raw.into());
                    *value = json!(replacement);
                } else {
                    alias_paths(value, paths, share, blocked);
                }
            }
        }
        Value::Array(items) => {
            for v in items {
                alias_paths(v, paths, share, blocked);
            }
        }
        _ => {}
    }
}

// Limit automatic context, never the user's actual question. Only insert complete
// rows, and only allow model actions for paths present in the final request.
fn compact_history(history: &[(String, String)]) -> Vec<(String, String)> {
    history
        .iter()
        .rev()
        .take(2)
        .rev()
        .map(|(q, a)| (q.chars().take(96).collect(), a.chars().take(220).collect()))
        .collect()
}

pub(super) fn prepare(
    tree: &Tree,
    vals: &Values,
    id: u32,
    report: &Report,
    changes: Vec<FolderChange>,
    prefs: &space_ai::store::Preferences,
    selection: &[u32],
    local_items: &[SelectableCleanupItem],
) -> Prompt {
    let blocked = {
        let mut b = prefs.protected.clone();
        b.extend(prefs.ignored.clone());
        b
    };
    let focus = Focus::from(report);
    let (dup_map, dup_clusters, dup_extra_bytes) =
        crate::app::smart_clean::compute_suspected_duplicates(local_items);
    let tokens = if selection.is_empty() && report.goal == 0 {
        focus::query_tokens(&report.question)
    } else {
        Vec::new()
    };
    let mut paths = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut remaining = if !selection.is_empty() {
        5200usize
    } else if report.chat && !tokens.is_empty() {
        2200
    } else if report.chat {
        1100
    } else {
        3600
    };
    let mut rows = Vec::new();
    let mut add = |path: PathBuf, bytes: u64, kind: &str, delta: Option<i64>| {
        if !seen.insert(path.clone()) || (kind == "候选" && !report.permits(&path)) {
            return;
        }
        if path.to_str().is_none() || (kind == "候选" && overlaps(&path, &blocked)) {
            return;
        }
        let mut row = json!({"path":path,"B":bytes,"类型":kind});
        if let Some(delta) = delta {
            row["变化B"] = json!(delta);
        }
        alias_paths(&mut row, &mut paths, prefs.share_paths, &blocked);
        let key = row["path"].as_str().unwrap_or_default();
        if key == "[受保护]" {
            return;
        }
        let key = key.to_owned();
        let candidate = report
            .evidence
            .as_ref()
            .and_then(|e| e.candidates.iter().find(|c| Path::new(&c.path) == path))
            .or_else(|| local_items.iter().find(|c| Path::new(&c.path) == path));
        if let Some(c) = candidate {
            if let Some(idx) = local_items.iter().position(|i| i.path == c.path)
                && let Some(dup) = dup_map.get(idx).and_then(|d| d.as_ref())
            {
                row["疑似重复"] = json!(format!(
                    "同组 {} 份 · {}（保留最新可省 {}）",
                    dup.count,
                    if dup.is_newest {
                        "当前为最新副本，建议保留"
                    } else {
                        "疑似旧/重复副本，可优先清理"
                    },
                    space_core::model::format_bytes(dup.extra_bytes)
                ));
            }
            let manual = c.manual_file()
                || tree.nodes[c.node as usize].is_dir()
                    && matches!(kind, "目标" | "选中")
                    && c.action != CleanupActionKind::PurgeBuildCache;
            row["类型"] = json!(if kind == "本机匹配" {
                "本机匹配"
            } else if manual {
                "逐项复核"
            } else {
                "候选"
            });
            row["风险"] = json!(c.tier);
            row["类别"] = json!(if c.software == "Cargo" {
                c.title.rsplit(" · ").next().unwrap_or(&c.title)
            } else {
                &c.title
            });
            row["影响"] = json!(c.side_effect);
            if kind != "本机匹配" {
                row["动作码"] = json!(if manual {
                    "manual"
                } else {
                    match c.action {
                        CleanupActionKind::RecycleBin | CleanupActionKind::RecycleContents => {
                            "recycle"
                        }
                        CleanupActionKind::BackupAndClean => "backup_clean",
                        CleanupActionKind::MoveAndJunction => "move_junction",
                        CleanupActionKind::PurgeBuildCache => "clear_build_cache",
                        CleanupActionKind::Official(OfficialCmd::PipCachePurge) => "pip_purge",
                        CleanupActionKind::Official(OfficialCmd::NpmCacheClean) => "npm_clean",
                        _ => "manual",
                    }
                });
            }
        } else if let Some(entry) = space_ai::knowledge::identify(&path) {
            row["类别"] = json!(format!("{}·{}", entry.software, entry.category));
            if matches!(kind, "目标" | "选中" | "候选") {
                row["影响"] = json!(entry.side_effect);
                if (kind == "候选" || focus == Focus::Plan)
                    && let Some(rule) = classify_path(&path)
                {
                    row["风险"] = json!(rule.tier);
                    row["处理"] = json!(if rule.tier == RiskTier::Tier0Safe {
                        rule.recommended_action
                    } else {
                        "转存到其他盘，总占用不变"
                    });
                }
            }
        } else if let Some(rule) = classify_path(&path)
            && rule.tier != RiskTier::Redline
        {
            row["类别"] = json!(rule.title);
        }
        let len = row.to_string().len() + 1;
        if len > remaining && kind != "目标" {
            paths.remove(&key);
            return;
        }
        remaining = remaining.saturating_sub(len);
        rows.push(row);
    };
    let targets = if selection.is_empty() {
        std::slice::from_ref(&id)
    } else {
        selection
    };
    for &node in targets {
        add(
            tree.path_of(node),
            vals.size[node as usize],
            if selection.is_empty() {
                "目标"
            } else {
                "选中"
            },
            changes
                .iter()
                .find(|change| change.node_id == Some(node))
                .map(|change| change.delta_bytes),
        );
    }
    if focus == Focus::Growth && selection.is_empty() {
        let root = tree.path_of(id);
        for (path, change) in changes
            .iter()
            .map(|c| (tree.root_path.join(&c.rel_path), c))
            .filter(|(p, _)| p.starts_with(&root))
            .take(6)
        {
            add(path, change.now_bytes, "目录", Some(change.delta_bytes));
        }
    }
    let mut keyword_hits = 0usize;
    if !tokens.is_empty() && report.policy.is_none() {
        let scope_path = tree.path_of(id);
        let mut matched_candidates: Vec<(usize, u64, PathBuf)> = local_items
            .iter()
            .filter_map(|c| {
                let p = Path::new(&c.path);
                if !p.starts_with(&scope_path)
                    || check_hard_redline(p).is_some()
                    || overlaps(p, &blocked)
                {
                    return None;
                }
                let hay = format!(
                    "{} {} {} {}",
                    c.path.to_lowercase(),
                    c.title.to_lowercase(),
                    c.software.to_lowercase(),
                    c.side_effect.to_lowercase()
                );
                let score = tokens.iter().filter(|t| hay.contains(t.as_str())).count();
                (score > 0).then(|| (score, c.bytes, p.to_path_buf()))
            })
            .collect();
        if matched_candidates.is_empty() {
            let mut fallback = Vec::new();
            for dev_id in space_ai::dev_cache::find(tree, vals, id) {
                if let Some(c) = crate::app::cleanup::candidate(tree, vals, dev_id, false) {
                    fallback.push(c);
                }
            }
            let quick = space_ai::rules::quick_scan_subtree(tree, vals, id, 1 << 20);
            for item in quick
                .tier0
                .into_iter()
                .chain(quick.tier1)
                .chain(quick.tier2)
            {
                if let Some(c) = crate::app::cleanup::candidate(tree, vals, item.node, false) {
                    fallback.push(c);
                }
            }
            matched_candidates = fallback
                .into_iter()
                .filter_map(|c| {
                    let p = Path::new(&c.path);
                    if !p.starts_with(&scope_path)
                        || check_hard_redline(p).is_some()
                        || overlaps(p, &blocked)
                    {
                        return None;
                    }
                    let hay = format!(
                        "{} {} {} {}",
                        c.path.to_lowercase(),
                        c.title.to_lowercase(),
                        c.software.to_lowercase(),
                        c.side_effect.to_lowercase()
                    );
                    let score = tokens.iter().filter(|t| hay.contains(t.as_str())).count();
                    (score > 0).then(|| (score, c.bytes, p.to_path_buf()))
                })
                .collect();
        }
        matched_candidates.sort_by_key(|(s, b, _)| (std::cmp::Reverse(*s), std::cmp::Reverse(*b)));
        for (_, bytes, path) in matched_candidates.into_iter().take(5) {
            keyword_hits += 1;
            add(path, bytes, "本机匹配", None);
        }

        let mut tree_matches: Vec<(usize, u64, PathBuf)> = Vec::new();
        for nid in tree.subtree(id) {
            if nid == id || vals.size[nid as usize] == 0 {
                continue;
            }
            let node = &tree.nodes[nid as usize];
            if node.is_pseudo() {
                continue;
            }
            let lname = node.lname();
            let mut score = 0usize;
            for t in &tokens {
                if lname == t.as_str() {
                    score += 100;
                } else if lname.contains(t.as_str()) {
                    score += 20;
                }
            }
            if score == 0 {
                continue;
            }
            let p = tree.path_of(nid);
            if check_hard_redline(&p).is_some() || overlaps(&p, &blocked) {
                continue;
            }
            tree_matches.push((score, vals.size[nid as usize], p));
        }
        tree_matches.sort_by_key(|(s, b, _)| (std::cmp::Reverse(*s), std::cmp::Reverse(*b)));
        let mut chosen_dirs: Vec<PathBuf> = Vec::new();
        for (_, bytes, path) in tree_matches {
            if chosen_dirs
                .iter()
                .any(|other| path.starts_with(other) || other.starts_with(&path))
            {
                continue;
            }
            chosen_dirs.push(path.clone());
            keyword_hits += 1;
            add(path, bytes, "本机匹配", None);
            if chosen_dirs.len() >= 4 {
                break;
            }
        }
    }
    if let Some(e) = &report.evidence {
        // Reserve room for concrete, disjoint usage sources before the
        // model's optional shortlist. JSON paths stay on the sent allowlist.
        for src in &e.sources {
            let n = &tree.nodes[src.node as usize];
            add(
                tree.path_of(src.node),
                src.bytes,
                if n.is_dir() { "目录" } else { "文件" },
                src.delta,
            );
        }
        let mut rules: Vec<_> = e.candidates.iter().filter(|c| !c.manual_file()).collect();
        rules.sort_by_key(|c| std::cmp::Reverse(c.bytes));
        let files = e.candidates.iter().filter(|c| c.manual_file());
        let quota = 8 - files.clone().take(4).count();
        for c in rules.into_iter().take(quota).chain(files).take(8) {
            add(PathBuf::from(&c.path), c.bytes, "候选", None);
        }
        for src in &e.sources {
            if let Some(file) = src.largest {
                add(tree.path_of(file), vals.size[file as usize], "文件", None);
            }
        }
        if selection.len() <= 1 && !e.growth {
            let root = targets[0];
            for (dir, bytes) in tree.top_largest_dirs(root, vals, 1, 5) {
                add(tree.path_of(dir), bytes, "目录", None);
            }
            for (file, bytes) in tree.top_largest_files(root, SizeMode::OnDisk, 4) {
                add(tree.path_of(file), bytes, "文件", None);
            }
        }
    } else if focus == Focus::Files {
        for &node in targets.iter().take(5) {
            for (file, size) in tree.top_largest_files(node, SizeMode::OnDisk, 6) {
                add(tree.path_of(file), size, "文件", None);
            }
        }
    } else if report.chat && focus == Focus::Cleanup && report.policy.is_none() {
        for &node in targets.iter().take(5) {
            let rules = space_ai::rules::quick_scan_subtree(tree, vals, node, 1 << 20);
            for item in rules
                .tier0
                .iter()
                .chain(&rules.tier1)
                .chain(&rules.tier2)
                .take(8)
            {
                add(PathBuf::from(&item.path), item.bytes, "候选", None);
            }
        }
    } else if report.chat && focus == Focus::Overview {
        // A follow-up should not walk the disk or resend the cleanup inventory.
        for &node in targets.iter().take(5) {
            let mut kids: Vec<_> = tree.nodes[node as usize]
                .children
                .iter()
                .copied()
                .filter(|&n| !tree.nodes[n as usize].is_pseudo() && vals.size[n as usize] > 0)
                .collect();
            let limit = if report.context.is_empty() { 5 } else { 3 };
            let key = |&n: &u32| std::cmp::Reverse(vals.size[n as usize]);
            if kids.len() > limit {
                kids.select_nth_unstable_by_key(limit, key);
                kids.truncate(limit);
            }
            kids.sort_unstable_by_key(key);
            for n in kids {
                add(
                    tree.path_of(n),
                    vals.size[n as usize],
                    if tree.nodes[n as usize].is_dir() {
                        "目录"
                    } else {
                        "文件"
                    },
                    None,
                );
            }
        }
    }
    let mut data = json!({"项目":rows});
    if dup_clusters > 0 && selection.is_empty() && !report.chat {
        data["疑似重复缓存汇总"] = json!({
            "组数": dup_clusters,
            "保留最新可省B": dup_extra_bytes,
        });
    }
    if !tokens.is_empty() && keyword_hits == 0 && report.policy.is_none() {
        data["本机关键词检索"] = json!(format!(
            "在当前扫描范围内未发现名称匹配 {} 的目录或缓存项",
            tokens.join(" / ")
        ));
    }
    if let Some(e) = &report.evidence {
        for (rebuildable, label) in [(true, "可直接重建"), (false, "另选，需重新下载")]
        {
            let items = e.candidates.iter().filter(|c| {
                c.action == CleanupActionKind::PurgeBuildCache && c.rebuildable() == rebuildable
            });
            let count = items.clone().count();
            if count > 0 {
                data["构建缓存汇总（含已列明细，勿重复相加）"][label] =
                    json!({"项":count,"预计释放B":items.map(|c|c.bytes).sum::<u64>()});
            }
        }
        let stats = e.compact(&paths, tree);
        if !stats.is_empty() {
            data["本地实测"] = json!(stats);
        }
        if !e.candidates.is_empty()
            && e.candidates
                .iter()
                .all(|c| c.action == CleanupActionKind::PurgeBuildCache)
        {
            data["本地结论"] = json!(
                "构建缓存由本机按目录结构核验。汇总已包含下方明细，请勿重复相加；可重建缓存与下载依赖分开处理。用户不需要逐项回答问题。建议等构建结束后，由用户选择可重建缓存，再一次性清除。"
            );
        } else if e.candidates.is_empty() {
            data["本地结论"] = json!(
                "无匹配项。优先指出同大小文件可查重或具体占用来源的管理方式；无法判断时说明缺少的证据，不把整个目录判为垃圾。"
            );
        }
    }
    if !selection.is_empty()
        && data["项目"].as_array().is_some_and(|rows| {
            rows.iter().filter(|r| r["类型"] == "选中").count() < selection.len()
        })
    {
        data["范围"] = json!("仅列出部分选中项，请勿推断省略内容");
    }
    if report.chat
        && selection.is_empty()
        && (focus == Focus::Software
            || (matches!(focus, Focus::Overview | Focus::Cleanup)
                && report.question.chars().any(|c| c.is_ascii_alphabetic())
                && report.context.is_empty()))
    {
        let software = focus::software_rows(tree, vals, id, report, &blocked);
        if !software.is_empty() || focus == Focus::Software {
            data["软件/占用B/低风险B"] = json!(software);
        }
    }
    if report.partial {
        data["覆盖"] = json!("扫描或对比不完整，不能推断缺失范围");
    }
    if focus == Focus::Growth {
        if let Some(seconds) = report.growth_span {
            data["实际间隔秒"] = json!(seconds);
        }
        if data["项目"]
            .as_array()
            .is_none_or(|rows| rows.iter().all(|row| row.get("变化B").is_none()))
        {
            data["对比"] = json!("无可核实的增长记录");
        }
    }
    if (report.allowed.is_some() || report.policy.is_some()) && focus != Focus::Plan {
        data["限制"] = json!("仅推荐列出的候选和逐项复核，其他项目只解释");
    }
    if selection.is_empty() {
        data["文件数"] = json!(vals.files[id as usize]);
        data["目录"] = json!(tree.nodes[id as usize].is_dir());
    }
    if !report.single
        && id == tree.root
        && tree.is_drive_root
        && let Some(space) = tree.space
    {
        data["总量B"] = json!(space.total);
        data["可用B"] = json!(space.avail);
    }
    if !report.context.is_empty() {
        data["对话"] = json!(compact_history(&report.context));
    }
    let mut content = format!("{data}\n{}", report.question);
    if !prefs.share_paths
        && let Ok(home) = std::env::var("USERPROFILE")
        && !home.is_empty()
    {
        content = content
            .replace(&home, "[用户目录]")
            .replace(&home.replace('\\', "\\\\"), "[用户目录]");
    }
    Prompt {
        system: if report.chat {
            chat_prompt_with(&prefs.prompt)
        } else {
            system_prompt_with(report.single, &prefs.prompt)
        },
        content,
        paths,
    }
}

pub(super) fn remap(answer: &mut AiAnalysisResult, paths: &BTreeMap<String, String>) {
    // Restore readable local paths in markdown prose strictly client-side after
    // receiving the response, replacing longest aliases first to avoid prefix collisions.
    let mut pairs: Vec<(&String, &String)> = paths.iter().collect();
    pairs.sort_unstable_by(|(a, _), (b, _)| b.len().cmp(&a.len()));
    for (alias, real) in pairs {
        if alias != real && answer.summary_markdown.contains(alias.as_str()) {
            answer.summary_markdown = answer.summary_markdown.replace(alias.as_str(), real);
        }
    }
    answer.suggestions.retain_mut(|s| {
        let Some(path) = paths.get(&s.path) else {
            answer.unmatched += 1;
            return false;
        };
        s.path = path.clone();
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn followups_cannot_widen_selected_or_allowed_scope() {
        let root = PathBuf::from(r"C:\Users\Alice\AppData\Local");
        let selected = root.join("Chrome");
        let nested = selected.join("Cache");
        let other = root.join("Chrome2").join("Cache");
        let report = Report {
            selected: vec![selected.clone()],
            allowed: Some(HashSet::from([nested.clone(), other.clone()])),
            ..Default::default()
        };
        assert!(report.permits(&nested));
        assert!(!report.permits(&selected));
        assert!(!report.permits(&other));
    }
    #[test]
    fn followups_bound_automatic_context_without_truncating_the_question() {
        use space_core::{model::NodeKind, scan::RawNode};
        let make = |name: String, kind: NodeKind| RawNode {
            name: name.into(),
            kind,
            alloc: 16 << 20,
            apparent: 16 << 20,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children: vec![],
        };
        let mut root = make("example".into(), NodeKind::Dir);
        for i in 0..30 {
            let mut folder = make(format!("Application{i}"), NodeKind::Dir);
            let mut child = make("CrashDumps".into(), NodeKind::Dir);
            child
                .children
                .push(make(format!("report-{i}.dmp"), NodeKind::File));
            folder.children.push(child);
            root.children.push(folder);
        }
        let tree = Tree::from_scan(root, PathBuf::from(r"D:\example"));
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let mut report = Report {
            chat: true,
            question: "为什么会生成这些文件？".into(),
            context: (1..=4)
                .map(|i| (format!("问题{i}"), "之前的分析。".repeat(400)))
                .collect(),
            ..Default::default()
        };
        let prefs = Default::default();
        let chat = prepare(&tree, &vals, tree.root, &report, vec![], &prefs, &[], &[]);
        assert!(!chat.system.contains("suggestions"));
        assert!(chat.content.ends_with(&report.question));
        assert!(chat.content.contains("问题4") && !chat.content.contains("问题2"));
        assert!(chat.paths.len() <= 4);
        assert!(chat.content.len() < 3000);
        report.chat = false;
        report.context.clear();
        report.evidence = Some(Arc::new(evidence::Evidence::collect(
            &tree,
            &vals,
            tree.root,
            &report,
            &[],
            &[],
            &[],
            None,
        )));
        let diagnostic = prepare(&tree, &vals, tree.root, &report, vec![], &prefs, &[], &[]);
        assert!(diagnostic.system.contains("suggestions"));
        assert!(diagnostic.content.len() < 3800);
        assert!(diagnostic.paths.values().any(|p| p.ends_with("CrashDumps")));
        for key in diagnostic.paths.keys() {
            assert!(diagnostic.content.contains(key));
        }
        report.chat = true;
        report.evidence = None;
        report.goal = 10 << 30;
        report.question = "解释清理方案".into();
        let plan = prepare(&tree, &vals, tree.root, &report, vec![], &prefs, &[1], &[]);
        assert_eq!(plan.paths.len(), 1);
        assert!(!plan.content.contains("CrashDumps"));
        assert!(!plan.system.contains("suggestions"));
    }

    #[test]
    fn free_form_question_includes_matching_nested_directories_and_candidates() {
        use space_core::{model::NodeKind, scan::RawNode};
        let file = |name: &str, bytes: u64| RawNode {
            name: name.into(),
            kind: NodeKind::File,
            alloc: bytes,
            apparent: bytes,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children: vec![],
        };
        let dir = |name: &str, children: Vec<RawNode>| RawNode {
            name: name.into(),
            kind: NodeKind::Dir,
            alloc: 0,
            apparent: 0,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children,
        };
        let root = dir(
            "D",
            vec![
                dir("Games", vec![file("big.pak", 2 << 30)]),
                dir(
                    "cash",
                    vec![dir(
                        ".actua-tools",
                        vec![dir(
                            "gradle",
                            vec![dir(
                                "caches",
                                vec![dir(
                                    "modules-2",
                                    vec![dir("files-2.1", vec![file("dep.jar", 700 << 20)])],
                                )],
                            )],
                        )],
                    )],
                ),
            ],
        );
        let tree = Tree::from_scan(root, PathBuf::from(r"D:\"));
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let report = Report {
            chat: true,
            question: "gradle是啥".into(),
            ..Default::default()
        };
        let prompt = prepare(
            &tree,
            &vals,
            tree.root,
            &report,
            vec![],
            &Default::default(),
            &[],
            &[],
        );
        assert!(
            prompt
                .paths
                .values()
                .any(|p| p.eq_ignore_ascii_case(r"D:\cash\.actua-tools\gradle")
                    || p.eq_ignore_ascii_case(
                        r"D:\cash\.actua-tools\gradle\caches\modules-2\files-2.1"
                    )),
            "expected gradle paths in prompt.paths: {:?}",
            prompt.paths
        );
        assert!(prompt.system.contains("真实扫描数据"));
        assert!(!prompt.system.contains("\"suggestions\""));
    }
    #[test]
    fn private_prompt_resolves_only_sent_paths() {
        let mut data = json!([{"path":"D:\\Private\\CrashDumps"},{"path":"D:\\Other\\CrashDumps"},{"path":"D:\\Documents\\contracts"}]);
        let mut paths = BTreeMap::new();
        alias_paths(&mut data, &mut paths, false, &[]);
        assert_eq!(paths.len(), 2);
        assert!(!data.to_string().contains("Private"));
        assert!(!data.to_string().contains("contracts"));
        let raw = format!(
            "```json\n{}\n```",
            json!({"suggestions":[{"path":data[0]["path"]},{"path":"D:\\Other\\CrashDumps"}]})
        );
        let mut result = AiAnalysisResult {
            unmatched: 0,
            suggestion_status: space_ai::client::SuggestionStatus::Provided,
            summary_markdown: String::new(),
            usage: Default::default(),
            suggestions: space_ai::client::parse_and_sanitize_suggestions(&raw).0,
            blocked_redline_count: 0,
        };
        remap(&mut result, &paths);
        assert_eq!(result.suggestions.len(), 1);
        assert_eq!(result.unmatched, 1);
        assert_eq!(result.suggestions[0].path, r"D:\Private\CrashDumps");
    }
}
