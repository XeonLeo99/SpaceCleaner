//! Scan-local software inventory and planning. All UI references resolve to
//! cleanup_items in the active scan; a plan never grants permission to delete.
use super::*;
use space_ai::{
    knowledge,
    planner::{self, Candidate, Constraints, Plan},
};
use std::path::Path;

pub(crate) struct Inventory {
    pub usage: Vec<knowledge::SoftwareUsage>,
    pub running: Vec<String>,
    // Maximum descendant mtime prevents an old directory hiding a recent file.
    pub newest: Vec<i64>,
}

pub(crate) struct LocalPlan {
    pub root: u32,
    pub policy: Constraints,
    pub result: Plan,
    pub request: String,
}

#[derive(Default)]
pub(crate) struct Insights {
    pub epoch: u64,
    pub inventory: Option<Inventory>,
    pub expanded: Option<usize>,
    pub by_risk: bool,
    pub goal: String,
    pub strategy: usize,
    pub request: String,
    pub plan: Option<LocalPlan>,
    pub keep_days: u32,
    pub keep_development: bool,
    pub keep_software: Vec<String>,
    pub invalidated: Vec<String>,
}

impl SelectableCleanupItem {
    pub(crate) fn as_candidate(&self, index: usize, inventory: Option<&Inventory>) -> Candidate {
        Candidate {
            index,
            path: self.path.clone().into(),
            bytes: self.bytes,
            tier: self.tier,
            action: self.action,
            modified: inventory
                .and_then(|inv| inv.newest.get(self.node as usize).copied())
                .unwrap_or(self.modified),
            software: self.software.clone(),
        }
    }
}

fn latest_changes(tree: &Tree) -> Vec<i64> {
    // Unknown file times must not be masked by an old timestamp on the parent.
    let mut newest: Vec<_> = tree
        .nodes
        .iter()
        .map(|n| if n.added() > 0 { n.added() } else { i64::MAX })
        .collect();
    // Arena construction always allocates a parent before its children.
    for (id, node) in tree.nodes.iter().enumerate().rev() {
        if node.parent != space_core::model::NONE && !node.is_pseudo() {
            let parent = node.parent as usize;
            newest[parent] = newest[parent].max(newest[id]);
        }
    }
    newest
}

pub(crate) fn keep_terms(text: &str, names: impl Iterator<Item = String>) -> Vec<String> {
    let text = text.to_lowercase();
    let mut terms = vec![];
    for part in text.split(['。', '，', ',', '；', ';', '\n', '！', '?', '？']) {
        if let Some(rest) = [
            "不要动",
            "别动",
            "不要清理",
            "不要删",
            "不清理",
            "不删除",
            "保留",
            "跳过",
            "排除",
            "不要影响",
            "不影响",
            "别删",
            "仍在用",
            "还在使用",
            "keep ",
            "exclude ",
        ]
        .iter()
        .find_map(|s| part.split_once(s).map(|(_, r)| r))
        {
            for name in rest.split(['、', '和', '及', '与']) {
                let name = name.trim().trim_end_matches(['的', '。']).trim();
                if !name.is_empty() {
                    terms.push(name.to_owned());
                }
            }
        }
    }
    let mut matched = vec![];
    for name in names {
        let lower = name.to_lowercase();
        if !lower.is_empty()
            && terms.iter().any(|term| {
                lower.contains(term)
                    || term.contains(&lower)
                    || lower
                        .split_whitespace()
                        .any(|s| s.len() >= 3 && term.contains(s))
            })
            && !matched.contains(&name)
        {
            matched.push(name);
        }
    }
    matched
}

impl SpaceCleanerApp {
    pub(super) fn refresh_software_usage(&mut self) {
        self.insights.epoch += 1;
        self.insights.inventory = None;
        self.insights.expanded = None;
        self.insights.plan = None;
        let (Some(tree), Some(values)) = (&self.tree, &self.full_values) else {
            return;
        };
        let weak = Arc::downgrade(tree);
        let vals = values.clone();
        let epoch = self.insights.epoch;
        let tx = self.async_tx.clone();
        std::thread::spawn(move || {
            let Some(tree) = weak.upgrade() else {
                return;
            };
            let usage = knowledge::summarize(&tree, &vals, tree.root);
            let newest = latest_changes(&tree);
            let running = space_ai::cleaner::detect_running_blockers();
            let _ = tx.send(AsyncAiMsg::Software(
                epoch,
                Inventory {
                    usage,
                    newest,
                    running,
                },
            ));
        });
    }

    pub(crate) fn analyze_growth(&mut self) {
        if let Some(tree) = &self.tree {
            self.request(
                tree.root,
                false,
                "哪些目录增长最快？按增量解释可能原因和核实方法，区分已知事实与推测。".into(),
                assistant::Intent::Ask {
                    follow: false,
                    preview: false,
                },
            );
        }
    }

    pub(crate) fn software_ai(&mut self, index: usize) {
        let Some(entry) = self
            .insights
            .inventory
            .as_ref()
            .and_then(|inv| inv.usage.get(index))
        else {
            return;
        };
        let ids = entry.roots.iter().copied().take(20).collect::<Vec<_>>();
        if let Some(tree) = &self.tree
            && !ids.is_empty()
        {
            self.request(
                tree.root,
                false,
                format!(
                    "分析 {} 的这些目录，区分程序、用户数据、缓存及可再生成文件。",
                    entry.software
                ),
                assistant::Intent::Software(ids),
            );
        }
    }

    pub(crate) fn toggle_keep(&mut self, name: String) {
        let list = &mut self.insights.keep_software;
        if list.contains(&name) {
            list.retain(|s| s != &name);
        } else {
            list.push(name);
        }
        self.insights.plan = None;
    }

    pub(crate) fn constraints(&self, question: &str, goal: u64, strategy: usize) -> Constraints {
        let mut options = Constraints {
            goal,
            strategy,
            keep_days: self.insights.keep_days,
            keep_development: self.insights.keep_development,
            keep_software: self.insights.keep_software.clone(),
            now: now_unix_secs(),
            excluded: self
                .persisted
                .prefs
                .protected
                .iter()
                .chain(&self.persisted.prefs.ignored)
                .cloned()
                .collect(),
        };
        let software = self
            .insights
            .inventory
            .iter()
            .flat_map(|inv| inv.usage.iter().map(|s| s.software.clone()))
            .chain(self.cleanup_items.iter().map(|i| i.software.clone()));
        for name in keep_terms(question, software) {
            if !options.keep_software.contains(&name) {
                options.keep_software.push(name);
            }
        }
        if [
            "保留开发环境",
            "不要动开发环境",
            "不影响开发环境",
            "跳过开发缓存",
        ]
        .iter()
        .any(|s| question.contains(s))
        {
            options.keep_development = true;
        }
        for (phrase, days) in [
            ("最近一周", 7),
            ("最近一个月", 30),
            ("近一个月", 30),
            ("近三个月", 90),
        ] {
            if question.contains(phrase)
                && ["保留", "跳过", "排除", "不要动"]
                    .iter()
                    .any(|s| question.contains(s))
            {
                options.keep_days = options.keep_days.max(days);
            }
        }
        for verb in ["保留最近", "保留近", "跳过最近", "排除最近", "不要动最近"]
        {
            if let Some((_, rest)) = question.split_once(verb)
                && let Some((n, _)) = rest.split_once('天')
                && let Ok(days) = n.trim().parse::<u32>()
            {
                options.keep_days = options.keep_days.max(days.min(36500));
            }
        }
        options
    }
    pub(crate) fn plan(&mut self) {
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let Some(tree) = &self.tree else {
            return;
        };
        let Some(gb) = self
            .insights
            .goal
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n > 0. && *n <= 1_000_000.)
        else {
            self.set_notice("请输入有效的目标容量（GB）");
            return;
        };
        let root = self.view_root;
        let scope = tree.path_of(root);
        let request = self.insights.request.trim().to_owned();
        let policy = self.constraints(
            &request,
            (gb * 1073741824.).ceil() as u64,
            self.insights.strategy,
        );
        if policy.keep_days > 0 && self.insights.inventory.is_none() {
            self.set_notice("正在核对目录内文件的修改时间，请稍后再试");
            return;
        }
        let candidates = self
            .cleanup_items
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.source != "手动选择" && c.node != root && Path::new(&c.path).starts_with(&scope)
            })
            .map(|(i, c)| c.as_candidate(i, self.insights.inventory.as_ref()))
            .collect::<Vec<_>>();
        let result = planner::plan(&candidates, &policy);
        self.insights.plan = Some(LocalPlan {
            root,
            policy,
            result,
            request,
        });
        self.center(CleanupPage::Plan);
    }
    pub(crate) fn explain_plan(&mut self) {
        if let Some(plan) = &self.insights.plan {
            let r = &plan.result;
            let goal = plan.policy.goal;
            let q = format!(
                "目标 {}，本地估计直接释放 {}，可移入回收站 {}，需备份 {}。共 {} 项，列出前 20 项以内。解释方案的取舍与影响，不能承诺释放或添加其他项目。",
                format_bytes(goal),
                format_bytes(r.immediate),
                format_bytes(r.recyclable),
                format_bytes(r.backup),
                r.indices.len()
            );
            self.request(plan.root, false, q, assistant::Intent::Plan(goal));
        }
    }
    pub(crate) fn preview_jobs(&self, jobs: &[CleanupJobItem]) -> Plan {
        let candidates = jobs
            .iter()
            .filter_map(|j| {
                self.cleanup_items
                    .iter()
                    .enumerate()
                    .find(|(_, i)| Path::new(&i.path) == j.path)
            })
            .map(|(i, item)| item.as_candidate(i, self.insights.inventory.as_ref()))
            .collect::<Vec<_>>();
        planner::preview(&candidates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_directory_cannot_hide_recent_or_undated_files() {
        use space_core::{model::NodeKind, scan::RawNode};
        let make = |name: &str, kind| RawNode {
            name: name.into(),
            kind,
            alloc: 1,
            apparent: 1,
            ctime: 10,
            mtime: 20,
            atime: 0,
            flags: 0,
            children: vec![],
        };
        let mut root = make("root", NodeKind::Dir);
        let mut folder = make("folder", NodeKind::Dir);
        let mut file = make("recent", NodeKind::File);
        file.ctime = 1_000_000;
        folder.children.push(file);
        root.children.push(folder);
        let mut tree = Tree::from_scan(root, r"D:\example".into());
        assert_eq!(latest_changes(&tree)[0], 1_000_000);
        tree.nodes[2].mtime = 0;
        tree.nodes[2].ctime = 0;
        assert_eq!(latest_changes(&tree)[0], i64::MAX);
    }
    #[test]
    fn explicit_software_exclusions_leave_unrelated_apps_eligible() {
        let names = || {
            ["Docker Desktop", "Google Chrome", "Steam"]
                .into_iter()
                .map(String::from)
        };
        assert_eq!(
            keep_terms("清理 Chrome 缓存，不要动 Docker 和 Steam", names()),
            ["Docker Desktop", "Steam"]
        );
        assert!(keep_terms("这些 Docker 缓存占了多少？", names()).is_empty());
    }
}
