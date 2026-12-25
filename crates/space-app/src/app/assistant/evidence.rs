//! Scan-local proof for a diagnosis. Only aggregate facts and bounded, aliased
//! rows enter the prompt. UI actions use the original scan IDs, never prose.
use super::*;
use std::cmp::Reverse;

#[derive(Default, Clone)]
pub(crate) struct Evidence {
    pub sources: Vec<Source>,
    pub candidates: Vec<SelectableCleanupItem>,
    pub growth: bool,
    pub excluded: usize,
    pub stats: space_ai::rules::QuickScanStats,
    pub restricted: usize,
    pub omitted: usize,
    pub elapsed: Option<i64>,
    pub incomplete: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Source {
    pub node: u32,
    pub bytes: u64,
    pub files: u32,
    pub delta: Option<i64>,
    pub categories: Vec<(&'static str, u64, u32)>,
    pub largest: Option<u32>,
    pub recent: u64,
    pub same_size: u32,
    pub small_files: bool,
    pub owner: Option<String>,
}

fn category(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("zip" | "rar" | "7z" | "tar" | "gz" | "iso" | "cab") => "压缩包和镜像",
        Some("msi" | "msix" | "exe" | "appx" | "msixbundle" | "appxbundle") => "程序和安装包",
        Some("jpeg" | "jpg" | "png" | "webp" | "heic" | "gif" | "bmp" | "raw") => "图片",
        Some("mp4" | "mov" | "avi" | "mkv" | "flv" | "webm" | "mp3" | "wav" | "flac") => "影音",
        Some("log" | "etl" | "dmp" | "mdmp") => "日志和转储",
        Some("safetensors" | "gguf" | "onnx" | "ckpt" | "pt" | "pth") => "模型权重",
        Some("vhd" | "vhdx" | "vdi" | "vmdk") => "虚拟磁盘",
        Some("sqlite" | "sqlite3" | "db" | "mdb" | "db3") => "数据库",
        Some("tmp" | "part" | "crdownload" | "download") => "临时和下载分片",
        Some("dll" | "pdb" | "lib" | "obj" | "sys" | "so") => "程序组件",
        Some("pdf" | "doc" | "docx" | "xlsx" | "pptx" | "txt" | "md") => "文档",
        Some("bin" | "pak" | "dat" | "assets" | "bundle") => "二进制数据",
        None => "无扩展名",
        _ => "其他类型",
    }
}

fn profile(
    tree: &Tree,
    vals: &Values,
    id: u32,
    delta: Option<i64>,
    blocked: &[PathBuf],
    period: Option<(i64, i64)>,
) -> Source {
    let path = tree.path_of(id);
    let mut info = Source {
        node: id,
        bytes: vals.size[id as usize],
        files: vals.files[id as usize],
        delta,
        owner: space_ai::knowledge::identify(&path).map(|e| e.software.clone()),
        ..Default::default()
    };
    // Names and types of protected files stay out of the breakdown. A nested
    // exclusion suppresses profiling the enclosing aggregate as well.
    if check_hard_redline(&path).is_some() || overlaps(&path, blocked) {
        return info;
    }
    let mut types = BTreeMap::<&str, (u64, u32)>::new();
    let mut sizes = std::collections::HashMap::<u64, u32>::new();
    // Cover dense small-file folders without growing a drive-wide size index.
    let preset = diagnosis_dup_preset(info.files);
    info.small_files = preset != 0;
    let threshold = DUP_MIN_PRESETS[preset].0;
    for node in space_ai::rules::inspectable_files(tree, id) {
        let n = &tree.nodes[node as usize];
        if n.alloc == 0 {
            continue;
        }
        let entry = types.entry(category(n.lname())).or_default();
        entry.0 = entry.0.saturating_add(n.alloc);
        entry.1 += 1;
        if info
            .largest
            .is_none_or(|old| tree.nodes[old as usize].alloc < n.alloc)
        {
            info.largest = Some(node);
        }
        if period.is_some_and(|(start, end)| n.added() > start && n.added() <= end && n.added() > 0)
        {
            info.recent = info.recent.saturating_add(n.alloc);
        }
        if n.apparent >= threshold {
            *sizes.entry(n.apparent).or_default() += 1;
        }
    }
    info.same_size = sizes.values().filter(|&&n| n > 1).sum();
    info.categories = types
        .into_iter()
        .map(|(label, (bytes, count))| (label, bytes, count))
        .collect();
    info.categories.sort_by_key(|&(_, bytes, _)| Reverse(bytes));
    info.categories.truncate(3);
    info
}

fn primary_sources(tree: &Tree, vals: &Values, id: u32) -> Vec<u32> {
    if !tree.nodes[id as usize].is_dir() {
        return vec![id];
    }
    let mut top = std::collections::BinaryHeap::new();
    for &child in &tree.nodes[id as usize].children {
        let bytes = vals.size[child as usize];
        if bytes > 0 && !tree.nodes[child as usize].is_pseudo() {
            top.push((Reverse(bytes), child));
            if top.len() > 3 {
                top.pop();
            }
        }
    }
    top.into_sorted_vec()
        .into_iter()
        .map(|(_, node)| node)
        .collect()
}

impl Evidence {
    pub(crate) fn anonymous_summary(
        &self,
        quick: usize,
        review: usize,
        conflicts: usize,
        filtered: usize,
    ) -> String {
        // Keep the export strictly allowlisted: no paths, free text, software
        // names, provider data, timestamps or fragments of the user's prompt.
        let s = self.stats;
        let mut lines = vec![
            format!(
                "SpaceCleaner {} · {} · 部分扫描/对比：{}",
                env!("CARGO_PKG_VERSION"),
                if self.growth { "增长" } else { "占用" },
                self.incomplete
            ),
            format!("快捷 {quick} · 逐项复核 {review}（含分歧 {conflicts}）"),
            format!(
                "保护或忽略 {} · 保留条件或范围 {} · 合并排除 {filtered} · 诊断截断 {}",
                self.excluded, self.restricted, self.omitted
            ),
        ];
        for (name, scope) in [
            ("红线", s.redline),
            ("读取受限", s.unavailable),
            ("低于门槛", s.below_threshold),
            ("未匹配目录规则", s.no_rule),
            ("仅限专用工具", s.root_only),
            ("时间或类型", s.age_or_type),
            ("子项截断", s.truncated),
        ] {
            if scope.count > 0 {
                lines.push(format!(
                    "{name} {} 处 · {}",
                    scope.count,
                    format_bytes(scope.bytes)
                ));
            }
        }
        for (i, src) in self.sources.iter().enumerate() {
            let types = src
                .categories
                .iter()
                .map(|(label, size, count)| format!("{label} {count} 个/{}", format_bytes(*size)))
                .collect::<Vec<_>>();
            if !types.is_empty() {
                lines.push(format!(
                    "来源 {}：{} · 同大小 {} 个",
                    i + 1,
                    types.join("，"),
                    src.same_size
                ));
            }
        }
        lines.join("\n")
    }

    pub(super) fn collect(
        tree: &Tree,
        vals: &Values,
        id: u32,
        report: &Report,
        selection: &[u32],
        changes: &[FolderChange],
        blocked: &[PathBuf],
        inventory: Option<&Arc<insights::Inventory>>,
    ) -> Self {
        let growth = Focus::from(report) == Focus::Growth && selection.is_empty();
        let mut out = Self {
            growth,
            elapsed: report.growth_span,
            incomplete: report.partial,
            ..Default::default()
        };
        let selected = if selection.is_empty() {
            std::slice::from_ref(&id)
        } else {
            selection
        };
        let mut roots = if growth {
            changes
                .iter()
                .filter_map(|c| c.node_id)
                .filter(|&node| tree.subtree(id).contains(&node))
                .collect::<Vec<_>>()
        } else {
            selected.to_vec()
        };
        roots.sort_unstable();
        let mut end = 0;
        roots.retain(|&node| {
            if node < end {
                return false;
            }
            end = tree.subtree(node).end;
            true
        });
        let mut sources = if !growth
            && selection.is_empty()
            && !report.single
            && (tree.is_drive_root || id != tree.root)
        {
            primary_sources(tree, vals, id)
        } else {
            roots.clone()
        };
        let delta = |node| {
            changes
                .iter()
                .find(|c| c.node_id == Some(node))
                .map(|c| c.delta_bytes)
        };
        sources.sort_by_key(|&node| {
            Reverse(delta(node).map_or(vals.size[node as usize], |v| v.unsigned_abs()))
        });
        let cutoff = report
            .scan_time
            .zip(report.growth_span)
            .map(|(time, span)| (time.saturating_sub(span), time));
        for node in sources.into_iter().take(3) {
            out.sources
                .push(profile(tree, vals, node, delta(node), blocked, cutoff));
        }
        let mut ids = HashSet::new();
        for &node in &roots {
            let n = &tree.nodes[node as usize];
            if !n.is_dir() {
                ids.insert(node);
                continue;
            }
            let build = dev_cache::find(tree, vals, node);
            if build.is_empty()
                && growth
                && node != id
                && space_ai::rules::eligible_node(tree, node)
            {
                ids.insert(node);
                continue;
            }
            if build.contains(&node) {
                ids.insert(node);
                continue;
            }
            // The user focused a regenerable cache itself. Offer its dedicated
            // contents-only action for explicit review, never a folder removal.
            if let Some(item) = cleanup::candidate(tree, vals, node, false)
                && item.contents_only()
                && !overlaps(Path::new(&item.path), blocked)
                && report.accepts(&item, inventory)
            {
                ids.insert(node);
                continue;
            }
            let rules = space_ai::rules::quick_scan_subtree(tree, vals, node, 1 << 20);
            ids.extend(build.iter().copied());
            out.stats.merge(rules.stats);
            ids.extend(
                rules
                    .tier0
                    .iter()
                    .chain(&rules.tier1)
                    .chain(&rules.tier2)
                    .filter(|c| {
                        !build.iter().any(|id| {
                            tree.subtree(c.node).contains(id) || tree.subtree(*id).contains(&c.node)
                        })
                    })
                    .map(|c| c.node),
            );
        }
        let mut accept = |item: &SelectableCleanupItem| {
            if overlaps(Path::new(&item.path), blocked) {
                out.excluded += 1;
                return false;
            }
            if !report.accepts(item, inventory) {
                out.restricted += 1;
                return false;
            }
            true
        };
        for node in ids {
            let Some(item) = cleanup::candidate(tree, vals, node, false) else {
                continue;
            };
            if tree.nodes[node as usize].is_dir()
                && (node == id || selected.contains(&node))
                && !item.focused_review()
            {
                continue;
            }
            if accept(&item) {
                out.candidates.push(item);
            } else if item.contents_only() && item.action == CleanupActionKind::RecycleContents {
                // A protected or recent child blocks the bulk job, not eligible siblings.
                let split = space_ai::rules::quick_scan_subtree(tree, vals, node, 1 << 20);
                out.stats.merge(split.stats);
                for child in split.tier0 {
                    if let Some(file) = cleanup::candidate(tree, vals, child.node, false)
                        && accept(&file)
                    {
                        out.candidates.push(file);
                    }
                }
            }
        }
        out.candidates
            .sort_by_key(|c| (c.tier != RiskTier::Tier0Safe, Reverse(c.bytes), c.node));
        out.omitted = out.candidates.len().saturating_sub(80);
        out.candidates.truncate(80);
        if !report.only_safe {
            out.candidates.extend(opportunities::shortlist(
                tree,
                vals,
                &roots,
                inventory.map(Arc::as_ref),
                report
                    .scan_time
                    .filter(|&t| t > 0)
                    .unwrap_or_else(now_unix_secs),
                accept,
            ));
        }
        out
    }
    pub(super) fn compact(&self, paths: &BTreeMap<String, String>, tree: &Tree) -> Vec<Value> {
        self.sources
            .iter()
            .filter_map(|s| {
                if s.categories.is_empty() {
                    return None;
                }
                let path = tree.path_of(s.node);
                let (alias, _) = paths.iter().find(|(_, p)| Path::new(p) == path)?;
                let mut item =
                    json!({"path":alias,"文件数":s.files,"类型/占用B/数量":s.categories});
                if s.same_size > 0 {
                    item["同大小文件数（未验证重复）"] = json!(s.same_size);
                }
                if self.growth {
                    item["期间新增或修改的现存文件B（非净增）"] = json!(s.recent);
                }
                Some(item)
            })
            .collect()
    }
}

impl Source {
    pub(crate) fn decision(&self) -> &'static str {
        match self.categories.first().map(|v| v.0) {
            Some("数据库" | "虚拟磁盘") => {
                "保留。数据库和虚拟磁盘可能包含完整的应用数据，不能当作普通缓存删除。"
            }
            Some("模型权重") => {
                "保留。模型文件可由模型管理器卸载，直接移除可能导致本地推理失败。"
            }
            Some("程序和安装包" | "程序组件") => {
                "保留安装目录。若不再使用软件，请通过系统卸载，以免破坏依赖。"
            }
            Some("压缩包和镜像" | "图片" | "影音" | "文档") if self.same_size > 0 => {
                "先比对同大小文件的内容，只处理确认重复的副本，至少保留一份。"
            }
            Some("压缩包和镜像" | "图片" | "影音" | "文档") => {
                "保留原件。优先查看下方最大文件，确认用途后再决定是否迁移。"
            }
            _ if self.same_size > 0 => "先查重。文件大小相同不代表内容相同，不能整目录清理。",
            Some("临时和下载分片" | "日志和转储") => {
                "仅凭扩展名不能确认文件闲置，未匹配安全规则的文件保留。"
            }
            _ => "缺少可再生成的依据，保留原目录。",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_core::{model::NodeKind, scan::RawNode};
    fn node(name: &str, mb: u64, children: Vec<RawNode>) -> RawNode {
        RawNode {
            name: name.into(),
            kind: if children.is_empty() {
                NodeKind::File
            } else {
                NodeKind::Dir
            },
            alloc: mb << 20,
            apparent: mb << 20,
            mtime: 900,
            ctime: 100,
            atime: 0,
            flags: 0,
            children,
        }
    }
    fn fixture() -> (Tree, Values) {
        let root = node(
            "Local",
            0,
            vec![
                node(
                    "cash",
                    0,
                    vec![
                        node("a.zip", 6, vec![]),
                        node("b.zip", 6, vec![]),
                        node("movie.mp4", 5, vec![]),
                        node("Documents", 0, vec![node("private.zip", 40, vec![])]),
                    ],
                ),
                node("D3DSCache", 0, vec![node("shader", 3, vec![])]),
                node("CrashDumps", 0, vec![node("error.dmp", 5, vec![])]),
            ],
        );
        let tree = Tree::from_scan(root, r"D:\Users\A\AppData\Local".into());
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        (tree, vals)
    }
    #[test]
    fn mixed_data_drive_offers_only_eligible_individual_files() {
        use space_core::model::{F_CLOUD_PLACEHOLDER, F_DENIED, F_REPARSE};
        let now = 90 * 86400;
        let mut recent = node("current.tmp", 300, vec![]);
        recent.ctime = now - 2 * 86400;
        let mut children = vec![
            node("work.tmp", 4, vec![]),
            node("trace.log.2", 12, vec![]),
            node("unfinished.crdownload", 111, vec![]),
            node("old.iso", 530, vec![]),
            node("recording.mp4", 490, vec![]),
            node("crash.mdmp", 50, vec![]),
            node(
                "Downloads",
                0,
                vec![
                    node("AppSetup.exe", 96, vec![]),
                    node("editor.exe", 110, vec![]),
                ],
            ),
            node("Documents", 0, vec![node("private.iso", 400, vec![])]),
            node("Backups", 0, vec![node("saved.zip", 300, vec![])]),
            node("user.db", 1024, vec![]),
            node("app.exe", 150, vec![]),
            node("work.bin", 512, vec![]),
            recent,
            node("secret.tmp", 799, vec![]),
            node("cache", 0, vec![node("0123456789abcdef_0", 50, vec![])]),
        ];
        for (index, flag) in [
            F_DENIED,
            F_REPARSE,
            F_CLOUD_PLACEHOLDER,
            space_core::scan::F_INCOMPLETE,
        ]
        .into_iter()
        .enumerate()
        {
            let mut f = node(&format!("blocked{index}.tmp"), 300, vec![]);
            f.flags = flag;
            children.push(f);
        }
        let tree = Tree::from_scan(
            node(
                "D:",
                0,
                vec![node("cash", 0, children), node("outside.dmp", 300, vec![])],
            ),
            r"D:\".into(),
        );
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let blocked = [PathBuf::from(r"d:\CASH\secret.tmp")];
        let mut report = Report {
            single: true,
            scan_time: Some(now),
            ..Default::default()
        };
        let proof = Evidence::collect(&tree, &vals, 1, &report, &[], &[], &blocked, None);
        assert_eq!(proof.candidates.len(), 7, "{:?}", proof.candidates);
        assert!(proof.candidates.iter().all(|c| c.manual_file()
            && !c.selected
            && !tree.nodes[c.node as usize].is_dir()
            && tree.subtree(1).contains(&c.node)));
        assert!(
            proof
                .candidates
                .iter()
                .any(|c| c.path.ends_with("AppSetup.exe"))
        );
        assert_eq!(proof.excluded, 1);
        let info = proof.anonymous_summary(0, 7, 0, 0);
        assert!(!info.contains("cash") && !info.contains(".exe") && !info.contains("secret"));
        report.evidence = Some(Arc::new(proof));
        let mut prefs = space_ai::store::Preferences::default();
        prefs.protected = blocked.into();
        let prompt = prepare(&tree, &vals, 1, &report, vec![], &prefs, &[], &[]);
        assert!(prompt.content.contains("逐项复核") && prompt.content.contains("manual"));
        assert!(!prompt.content.contains("Tier0Safe") && !prompt.content.contains("secret.tmp"));
        let item = report.evidence.as_ref().unwrap().candidates[0].clone();
        let hit = space_ai::client::AiSuggestion {
            path: item.path.clone(),
            tier: item.tier,
            action: "manual".into(),
            reason: "已解压？".into(),
            side_effect: String::new(),
            title: String::new(),
        };
        report.hits.push(hit.clone());
        assert_eq!(report.review_rank(&item), Some(0));
        report.hits[0].tier = RiskTier::Tier0Safe;
        assert!(report.review_rank(&item).is_none());
        report.hits.push(hit);
        assert!(report.review_rank(&item).is_none());
        report.only_safe = true;
        assert!(
            Evidence::collect(&tree, &vals, 1, &report, &[], &[], &[], None)
                .candidates
                .is_empty()
        );
    }

    #[test]
    fn nonstandard_gradle_requires_confirmation_and_honors_retention_and_protected_children() {
        let tree = Tree::from_scan(
            node(
                "caches",
                0,
                vec![node(
                    "build-cache-1",
                    0,
                    vec![
                        node("build-cache-1.lock", 0, vec![]),
                        node("0123456789abcdef0123456789abcdef", 350, vec![]),
                    ],
                )],
            ),
            r"D:\cash\.actua-tools\gradle\caches".into(),
        );
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let mut report = Report::default();
        let proof = Evidence::collect(&tree, &vals, 0, &report, &[], &[], &[], None);
        assert_eq!(proof.candidates.len(), 1);
        let c = &proof.candidates[0];
        assert_eq!(
            (c.tier, c.action, c.selected),
            (
                RiskTier::Tier2Confirm,
                CleanupActionKind::PurgeBuildCache,
                false
            )
        );
        let preview = space_ai::planner::preview(&[c.as_candidate(0, None)]);
        assert_eq!(
            (preview.immediate, preview.recyclable, preview.backup),
            (350 << 20, 0, 0)
        );
        assert!(c.rebuildable());
        report.evidence = Some(Arc::new(proof));
        let prompt = prepare(
            &tree,
            &vals,
            0,
            &report,
            vec![],
            &Default::default(),
            &[],
            &[],
        );
        assert!(
            prompt.content.contains("可直接重建") && prompt.content.contains("clear_build_cache")
        );
        assert!(
            Evidence::collect(&tree, &vals, 0, &report, &[], &[], &[tree.path_of(3)], None)
                .candidates
                .is_empty()
        );
        report.policy = Some(space_ai::planner::Constraints {
            keep_development: true,
            strategy: 2,
            ..Default::default()
        });
        assert!(
            Evidence::collect(&tree, &vals, 0, &report, &[], &[], &[], None)
                .candidates
                .is_empty()
        );
    }

    #[test]
    fn downloaded_dependencies_are_separate_from_local_build_outputs() {
        for base in [r"D:\cash\.actua-tools\gradle", r"C:\Users\Demo\.gradle"] {
            let mut artifact = node("demo.jar", 772, vec![]);
            for part in [
                "27ea854a134c2f8ce5de60b521e1836bf125ac03",
                "1.0",
                "demo",
                "org.example",
                "files-2.1",
            ] {
                artifact = node(part, 0, vec![artifact]);
            }
            let caches = node(
                "caches",
                0,
                vec![
                    node(
                        "modules-2",
                        0,
                        vec![node("modules-2.lock", 0, vec![]), artifact],
                    ),
                    node(
                        "8.11",
                        0,
                        vec![node(
                            "generated-gradle-jars",
                            0,
                            vec![
                                node("generated-gradle-jars.lock", 0, vec![]),
                                node("gradle-api-8.11.jar", 177, vec![]),
                            ],
                        )],
                    ),
                ],
            );
            let tree = Tree::from_scan(node("gradle", 0, vec![caches]), base.into());
            let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
            let proof = Evidence::collect(&tree, &vals, 0, &Report::default(), &[], &[], &[], None);
            assert_eq!(proof.candidates.len(), 2);
            assert_eq!(
                proof
                    .candidates
                    .iter()
                    .filter(|c| c.rebuildable())
                    .map(|c| c.bytes)
                    .sum::<u64>(),
                177 << 20
            );
            assert!(
                proof
                    .candidates
                    .iter()
                    .all(|c| c.action == CleanupActionKind::PurgeBuildCache && !c.selected)
            );
        }
    }

    #[test]
    fn focused_cache_offers_contents_and_filters_the_parent_before_ranking_siblings() {
        let now = 100 * 86400;
        let mut recent = node("fresh.bin", 8, vec![]);
        recent.ctime = now - 86400;
        let tree = Tree::from_scan(
            node(
                "Local",
                0,
                vec![
                    node("D3DSCache", 0, vec![recent, node("old.bin", 6, vec![])]),
                    node("npm-cache", 0, vec![node("package.tmp", 5, vec![])]),
                ],
            ),
            r"D:\Users\Example\AppData\Local".into(),
        );
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let mut report = Report {
            single: true,
            scan_time: Some(now),
            ..Default::default()
        };
        for (id, action) in [
            (1, CleanupActionKind::RecycleContents),
            (4, CleanupActionKind::Official(OfficialCmd::NpmCacheClean)),
        ] {
            let proof = Evidence::collect(&tree, &vals, id, &report, &[], &[], &[], None);
            assert_eq!(proof.candidates.len(), 1);
            assert_eq!(proof.candidates[0].action, action);
            assert!(!proof.candidates[0].selected);
        }
        let inv = Arc::new(insights::Inventory::build(&tree, &vals));
        report.policy = Some(space_ai::planner::Constraints {
            now,
            keep_days: 14,
            strategy: 2,
            ..Default::default()
        });
        let proof = Evidence::collect(&tree, &vals, 1, &report, &[], &[], &[], Some(&inv));
        assert_eq!(proof.candidates.len(), 1);
        assert_eq!(proof.candidates[0].node, 3);
        assert!(proof.restricted > 0);
        let proof = Evidence::collect(
            &tree,
            &vals,
            1,
            &report,
            &[],
            &[],
            &[tree.path_of(3)],
            Some(&inv),
        );
        assert!(proof.candidates.is_empty());
    }

    #[test]
    fn portable_cache_needs_index_markers_and_keeps_only_ranked_data_files() {
        let mut files = vec![
            node("index", 1, vec![]),
            node("index-dir", 0, vec![node("the-real-index", 1, vec![])]),
        ];
        for i in 0..100 {
            let mut file = node(&format!("{i:016x}_0"), 1, vec![]);
            file.alloc = 128 * 1024 + i;
            file.apparent = 128 * 1024;
            files.push(file);
        }
        let tree = Tree::from_scan(node("cash", 0, files), r"D:\cash".into());
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let proof = Evidence::collect(&tree, &vals, 0, &Report::default(), &[], &[], &[], None);
        assert_eq!(proof.sources[0].same_size, 102);
        assert_eq!(proof.candidates.len(), 8);
        assert_eq!(proof.candidates[0].bytes, 128 * 1024 + 99);
        assert!(
            proof
                .candidates
                .iter()
                .all(|c| c.manual_file() && c.path.ends_with("_0"))
        );
    }

    #[test]
    fn growth_is_bounded_and_has_measured_context_and_actions() {
        let (tree, vals) = fixture();
        let mut report = Report {
            question: "分析增长来源".into(),
            scan_time: Some(1000),
            growth_span: Some(200),
            ..Default::default()
        };
        let changes = vec![FolderChange {
            rel_path: "D3DSCache".into(),
            node_id: Some(7),
            before_bytes: 1 << 20,
            now_bytes: 3 << 20,
            delta_bytes: 2 << 20,
        }];
        let proof = Evidence::collect(&tree, &vals, 0, &report, &[], &changes, &[], None);
        assert_eq!(proof.candidates.len(), 1);
        assert_eq!(proof.candidates[0].node, 7);
        assert_eq!(proof.sources[0].recent, 3 << 20);
        assert_eq!(proof.sources[0].delta, Some(2 << 20));
        report.evidence = Some(Arc::new(proof));
        let prompt = prepare(
            &tree,
            &vals,
            0,
            &report,
            changes,
            &Default::default(),
            &[],
            &[],
        );
        assert!(
            prompt.content.contains("动作码")
                && prompt.content.contains("变化B")
                && prompt.content.contains("本地实测")
        );
        assert!(!prompt.content.contains("CrashDumps") && !prompt.content.contains("AppData"));
        assert!(
            Evidence::collect(&tree, &vals, 0, &report, &[], &[], &[], None)
                .candidates
                .is_empty()
        );
    }
    #[test]
    fn empty_model_list_does_not_erase_independent_local_matches() {
        let (tree, vals) = fixture();
        let report = Report::default();
        let proof = Evidence::collect(&tree, &vals, 0, &report, &[], &[], &[tree.path_of(9)], None);
        assert_eq!(proof.candidates.len(), 1);
        assert_eq!(proof.candidates[0].node, 7);
        assert_eq!(proof.candidates[0].tier, RiskTier::Tier0Safe);
        assert!(!proof.candidates[0].selected);
        let cash = Evidence::collect(
            &tree,
            &vals,
            1,
            &Report {
                single: true,
                ..Default::default()
            },
            &[],
            &[],
            &[],
            None,
        );
        assert!(cash.candidates.is_empty());
        let source = &cash.sources[0];
        assert_eq!(source.categories[0], ("压缩包和镜像", 12 << 20, 2));
        assert_eq!(source.same_size, 2);
        assert_eq!(source.largest, Some(2));
        let direct = Evidence::collect(
            &tree,
            &vals,
            9,
            &Report {
                single: true,
                ..Default::default()
            },
            &[],
            &[],
            &[],
            None,
        );
        assert_eq!(direct.candidates[0].node, 10);
    }
}
