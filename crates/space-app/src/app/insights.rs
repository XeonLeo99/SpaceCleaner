//! Scan-local software inventory and planning. All UI references resolve to
//! cleanup_items in the active scan; a plan never grants permission to delete.
use super::*;
use space_ai::{
    knowledge,
    planner::{self, Candidate, Constraints, Plan},
};
use std::path::Path;

pub(crate) struct Inventory {
    pub locations: knowledge::locations::Locations,
    pub models: Vec<bool>,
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
    pub inventory: Option<Arc<Inventory>>,
    pub keep_models: bool,
    pub dialogue: super::dialogue::Dialogue,
    pub expanded: Option<usize>,
    pub show_unassigned: bool,
    pub installed_limit: usize,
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
    pub(crate) fn as_candidate(
        &self,
        index: usize,
        inventory: Option<&Arc<Inventory>>,
    ) -> Candidate {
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

impl Inventory {
    pub(super) fn build(tree: &Tree, vals: &Values) -> Self {
        let usage = knowledge::summarize(tree, vals, tree.root);
        Self {
            locations: knowledge::locations::summarize(tree, vals, &usage),
            usage,
            newest: latest_changes(tree),
            models: knowledge::model_nodes(tree),
            running: space_ai::cleaner::detect_running_blockers(),
        }
    }
}

impl SpaceCleanerApp {
    pub(crate) fn inspect_files(&mut self, id: u32, duplicates: bool) {
        if self.stale_tree || self.active_scan.is_some() || self.cleanup_busy {
            return;
        }
        let Some(tree) = &self.tree else {
            return;
        };
        if !tree.nodes.get(id as usize).is_some_and(|n| n.is_dir())
            || self.blocked(&tree.path_of(id))
            || check_hard_redline(&tree.path_of(id)).is_some()
        {
            return;
        }
        if self.filter_idx.is_some() || !self.applied_query.is_empty() {
            self.filter_input.clear();
            self.apply_filter(None);
        }
        self.navigate_to(id);
        if duplicates {
            self.tab = MainTab::Dupes;
            self.dup_min_idx = self
                .full_values
                .as_ref()
                .map_or(0, |v| diagnosis_dup_preset(v.files[id as usize]));
            self.start_dupes_scan();
        } else {
            self.rank_desc = true;
            self.rank_limit = 50;
            self.tab = MainTab::Ranking;
        }
    }
    pub(crate) fn manage_apps(&mut self) {
        if let Err(e) = open_file_default(Path::new("ms-settings:appsfeatures")) {
            self.set_notice(format!("无法打开 Windows 应用管理：{e}"));
        }
    }
    pub(crate) fn has_retention(&self) -> bool {
        let state = &self.insights;
        state.keep_models
            || state.keep_development
            || state.keep_days != 0
            || !state.keep_software.is_empty()
    }
    pub(crate) fn analyze_growth(&mut self) {
        if let Some(tree) = &self.tree {
            self.request(
                tree.root,
                false,
                "定位增长来源，列出增量、当前占用及可处理项，给出清理或保留结论。".into(),
                assistant::Intent::Diagnose,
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
    pub(crate) fn retention_allows(&self, index: usize) -> bool {
        let state = &self.insights;
        if !self.has_retention() {
            return true;
        }
        let Some(item) = self.cleanup_items.get(index) else {
            return false;
        };
        let Some(inv) = &state.inventory else {
            return false;
        };
        if state.keep_models && inv.models.get(item.node as usize).copied().unwrap_or(true) {
            return false;
        }
        planner::allows(
            &item.as_candidate(index, Some(inv)),
            &self.constraints("", 0, 2),
        )
    }

    pub(crate) fn constraints(&self, question: &str, goal: u64, strategy: usize) -> Constraints {
        let mut options = Constraints {
            goal,
            strategy,
            keep_days: self.insights.keep_days,
            keep_development: self.insights.keep_development,
            keep_models: self.insights.keep_models,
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
        if !question.is_empty() {
            let edit = space_ai::conversation::protections(question, &knowledge::software_names());
            options.keep_days = options.keep_days.max(edit.keep_days.unwrap_or_default());
            options.keep_models |= edit.keep_models.unwrap_or(false);
            options.keep_development |= edit.keep_development.unwrap_or(false);
            options.keep_software.extend(edit.keep_software);
            if !edit.warnings.is_empty()
                && let Some(tree) = &self.tree
            {
                options.excluded.push(tree.root_path.clone());
            }
        }
        if options.keep_models
            && let Some(inv) = &self.insights.inventory
        {
            options.excluded.extend(
                self.cleanup_items
                    .iter()
                    .filter(|c| inv.models.get(c.node as usize).copied().unwrap_or(true))
                    .map(|c| PathBuf::from(&c.path)),
            );
        }
        options
    }
    pub(crate) fn plan(&mut self) {
        let request = self.insights.request.trim().to_owned();
        if !request.is_empty() {
            self.insights.dialogue.scope = Some(self.view_root);
            self.local_message(&request, true);
            return;
        }
        self.insights.dialogue.undo = None;
        self.insights.dialogue.turns.clear();
        self.trends.query = None;
        self.build_plan(self.view_root, false, String::new());
        if self.insights.plan.is_some() {
            self.center(CleanupPage::Plan);
        }
    }
    pub(super) fn build_plan(&mut self, root: u32, alternate: bool, request: String) {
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
        let scope = tree.path_of(root);
        let policy = self.constraints("", (gb * 1073741824.).ceil() as u64, self.insights.strategy);
        if policy.keep_days > 0 && self.insights.inventory.is_none() {
            self.set_notice("正在核对目录内文件的修改时间，请稍后再试");
            return;
        }
        let candidates = self
            .cleanup_items
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                !c.manual_file() && c.node != root && Path::new(&c.path).starts_with(&scope)
            })
            .map(|(i, c)| c.as_candidate(i, self.insights.inventory.as_ref()))
            .collect::<Vec<_>>();
        let result = if alternate
            && let Some(previous) = self.insights.plan.as_ref().filter(|p| p.root == root)
        {
            planner::alternative(&candidates, &policy, &previous.result.indices)
        } else {
            planner::plan(&candidates, &policy)
        };
        // A new retention request must also retire previously selected conflicts.
        // Scope changes alone do not silently discard unrelated manual work.
        let mut protection = policy.clone();
        protection.strategy = 2;
        let mut retired = 0;
        for (index, item) in self.cleanup_items.iter_mut().enumerate() {
            if item.selected
                && !planner::allows(
                    &item.as_candidate(index, self.insights.inventory.as_ref()),
                    &protection,
                )
            {
                item.selected = false;
                item.identity = None;
                retired += 1;
            }
        }
        self.insights.dialogue.retired = retired;
        self.insights.dialogue.scan = None;
        self.insights.dialogue.error = None;
        self.insights.dialogue.alternate = alternate;
        self.insights.dialogue.revision += 1;
        self.insights.dialogue.scope = Some(root);
        self.insights.plan = Some(LocalPlan {
            root,
            policy,
            result,
            request,
        });
    }
    pub(crate) fn explain_plan(&mut self) {
        if let Some(plan) = &self.insights.plan {
            let r = &plan.result;
            let goal = plan.policy.goal;
            let q = format!(
                "{}方案，目标 {}，本地估计直接释放 {}，可移入回收站 {}，需备份 {}。共 {} 项，最多列 20 项。解释取舍与影响，不能承诺释放或添加其他项目。",
                ["保守", "均衡", "深度"][plan.policy.strategy],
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
        let keep_terms = |text| {
            space_ai::conversation::protections(text, &knowledge::software_names()).keep_software
        };
        assert_eq!(
            keep_terms("清理 Chrome 缓存，不要动 Docker 和 Steam"),
            ["Docker Desktop", "Steam"]
        );
        assert!(keep_terms("这些 Docker 缓存占了多少？").is_empty());
    }
}
