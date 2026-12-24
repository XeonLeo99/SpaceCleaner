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
    pub owner: Option<String>,
}

fn category(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("zip" | "rar" | "7z" | "tar" | "gz" | "iso" | "cab") => "压缩包和镜像",
        Some("msi" | "msix" | "exe" | "appx") => "程序和安装包",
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
        if n.apparent >= 1 << 20 {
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
    pub(super) fn collect(
        tree: &Tree,
        vals: &Values,
        id: u32,
        report: &Report,
        selection: &[u32],
        changes: &[FolderChange],
        blocked: &[PathBuf],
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
        let mut sources = if !growth && selection.is_empty() && !report.single {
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
        for node in roots {
            let n = &tree.nodes[node as usize];
            if !n.is_dir() || (growth && node != id && space_ai::rules::eligible_node(tree, node)) {
                ids.insert(node);
                continue;
            }
            let rules = space_ai::rules::quick_scan_subtree(tree, vals, node, 1 << 20);
            out.excluded += rules.protected_redline_count;
            if rules.tier0.is_empty()
                && !growth
                && classify_path(&tree.path_of(node)).is_some_and(|m| m.tier == RiskTier::Tier0Safe)
                && !matches!(n.lname(), "temp" | "minidump" | "crashdumps")
            {
                // A selected cache can contain thousands of sub-MiB files.
                // Offer individual matching files, never the analyzed folder.
                ids.extend(
                    tree.top_largest_files(node, SizeMode::OnDisk, 12)
                        .into_iter()
                        .map(|(id, _)| id),
                );
            }
            ids.extend(
                rules
                    .tier0
                    .iter()
                    .chain(&rules.tier1)
                    .chain(&rules.tier2)
                    .take(80)
                    .map(|c| c.node),
            );
        }
        for node in ids {
            let path = tree.path_of(node);
            if !report.permits(&path)
                || overlaps(&path, blocked)
                || (tree.nodes[node as usize].is_dir() && (node == id || selected.contains(&node)))
            {
                out.excluded += 1;
                continue;
            }
            if let Some(item) = cleanup::candidate(tree, vals, node, false) {
                out.candidates.push(item);
            } else {
                out.excluded += 1;
            }
        }
        out.candidates
            .sort_by_key(|c| (c.tier != RiskTier::Tier0Safe, Reverse(c.bytes), c.node));
        out.candidates.truncate(80);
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
        let proof = Evidence::collect(&tree, &vals, 0, &report, &[], &changes, &[]);
        assert_eq!(proof.candidates.len(), 1);
        assert_eq!(proof.candidates[0].node, 7);
        assert_eq!(proof.sources[0].recent, 3 << 20);
        assert_eq!(proof.sources[0].delta, Some(2 << 20));
        report.evidence = Some(Arc::new(proof));
        let prompt = prepare(&tree, &vals, 0, &report, changes, &Default::default(), &[]);
        assert!(
            prompt.content.contains("动作码")
                && prompt.content.contains("变化B")
                && prompt.content.contains("本地实测")
        );
        assert!(!prompt.content.contains("CrashDumps") && !prompt.content.contains("AppData"));
        assert!(
            Evidence::collect(&tree, &vals, 0, &report, &[], &[], &[])
                .candidates
                .is_empty()
        );
    }
    #[test]
    fn empty_model_list_does_not_erase_independent_local_matches() {
        let (tree, vals) = fixture();
        let report = Report::default();
        let proof = Evidence::collect(&tree, &vals, 0, &report, &[], &[], &[tree.path_of(9)]);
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
        );
        assert_eq!(direct.candidates[0].node, 10);
    }
}
