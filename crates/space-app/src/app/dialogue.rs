//! Local plan conversations never enter the provider queue. Save only explicit
//! structured defaults. Drafts and undo are tied to one installed scan.
use super::*;
use insights::Insights;
use space_ai::{
    conversation::{self, Edit},
    knowledge,
    store::PlanningDefaults,
};

#[derive(Default)]
pub(crate) struct Dialogue {
    pub open: bool,
    pub revision: u64,
    pub scope: Option<u32>,
    pub turns: Vec<(String, String)>,
    pub error: Option<String>,
    pub scan: Option<(PathBuf, String)>,
    pub alternate: bool,
    pub retired: usize,
    pub undo: Option<(PlanningDefaults, u32)>,
}

impl Insights {
    pub(super) fn from_defaults(saved: Option<&PlanningDefaults>) -> Self {
        let mut state = Self {
            goal: "10".into(),
            ..Default::default()
        };
        if let Some(saved) = saved {
            state.apply_defaults(saved);
        }
        state
    }
    fn apply_defaults(&mut self, p: &PlanningDefaults) {
        self.goal = if p
            .goal
            .parse::<f64>()
            .is_ok_and(|v| v > 0. && v <= 1_000_000.)
        {
            p.goal.clone()
        } else {
            "10".into()
        };
        self.strategy = p.strategy.min(2);
        self.keep_days = p.keep_days.min(36500);
        self.keep_development = p.keep_development;
        self.keep_models = p.keep_models;
        self.keep_software = p.keep_software.clone();
    }
    fn defaults(&self) -> PlanningDefaults {
        PlanningDefaults {
            goal: self.goal.clone(),
            strategy: self.strategy,
            keep_days: self.keep_days,
            keep_development: self.keep_development,
            keep_models: self.keep_models,
            keep_software: self.keep_software.clone(),
        }
    }
    fn merge(&mut self, edit: &Edit, saved: Option<&PlanningDefaults>) {
        if edit.reset {
            self.apply_defaults(saved.unwrap_or(&PlanningDefaults::default()));
        }
        if let Some(bytes) = edit.goal {
            self.goal = (bytes as f64 / 1073741824.).to_string();
        }
        if let Some(strategy) = edit.strategy {
            self.strategy = strategy.min(2);
        }
        if let Some(days) = edit.keep_days {
            self.keep_days = days;
        }
        if let Some(v) = edit.keep_development {
            self.keep_development = v;
        }
        if let Some(v) = edit.keep_models {
            self.keep_models = v;
        }
        self.keep_software
            .retain(|name| !edit.remove_software.contains(name));
        for name in &edit.keep_software {
            if !self.keep_software.contains(name) {
                self.keep_software.push(name.clone());
            }
        }
    }
    pub(crate) fn retained(&self) -> Vec<String> {
        let mut names = self.keep_software.clone();
        if self.keep_models {
            names.push("AI 模型".into());
        }
        if self.keep_development {
            names.push("开发环境".into());
        }
        if self.keep_days > 0 {
            names.push(format!("最近 {} 天", self.keep_days));
        }
        names
    }
}

impl SpaceCleanerApp {
    pub(crate) fn remember_plan(&mut self, save: bool) {
        if save && self.insights.plan.is_none() {
            self.set_notice("请先生成方案并核对保留条件");
            return;
        }
        let previous = self.persisted.prefs.planning.take();
        self.persisted.prefs.planning = save.then(|| self.insights.defaults());
        if let Err(error) = save_config(&self.persisted) {
            self.persisted.prefs.planning = previous;
            self.set_notice(format!("偏好未保存：{error}"));
            return;
        }
        self.set_notice(if save {
            "已记住目标、策略和保留条件"
        } else {
            "已清除默认偏好，本次方案仍保留"
        });
    }
    pub(crate) fn plan_scan(&mut self) {
        if let Some((path, question)) = self.insights.dialogue.scan.take() {
            self.start_scan(path.clone());
            if let Some(scan) = &mut self.active_scan
                && scan.target == path
            {
                scan.plan_question = Some(question);
                self.insights.dialogue.open = false;
                self.show_result = false;
            }
        }
    }
    pub(crate) fn undo_plan_edit(&mut self) {
        if let Some((settings, root)) = self.insights.dialogue.undo.take() {
            self.insights.apply_defaults(&settings);
            self.insights.dialogue.turns.pop();
            self.insights.dialogue.scan = None;
            self.build_plan(root, false, "已撤销上一次修改".into());
        }
    }
    pub(crate) fn show_local_plan(&mut self) {
        self.trends.query = None;
        self.show_inspector = true;
        self.show_result = false;
        self.assistant.history_open = false;
        self.insights.dialogue.open = true;
    }
    pub(crate) fn plan_details(&mut self) {
        if let Some(p) = &self.insights.plan {
            self.navigate_to(p.root);
        }
        self.center(CleanupPage::Plan);
    }
    pub(crate) fn local_message(&mut self, text: &str, force: bool) -> bool {
        if !self.cleanup_busy
            && self.active_scan.is_none()
            && self.ai_progress.is_none()
            && !self.stale_tree
            && let Some(query) = trends::LocalQuery::parse(text)
        {
            self.local_query(text, query);
            return true;
        }
        let active = self.insights.dialogue.open
            || self.show_result
                && self.assistant.current.as_ref().is_some_and(|r| r.goal > 0)
                && self.insights.plan.is_some();
        let edit = conversation::parse(text, active || force, &knowledge::software_names());
        if edit.is_none() && !self.insights.dialogue.open && !force {
            return false;
        }
        if self.active_scan.is_some()
            || self.cleanup_busy
            || self.ai_progress.is_some()
            || self.stale_tree
        {
            self.set_notice("请等待当前操作结束后再规划");
            return true;
        }
        self.show_local_plan();
        self.active_field = ActiveField::None;
        self.insights.dialogue.scan = None;
        let Some(edit) = edit else {
            self.insights.dialogue.error = Some(
                "未识别规划条件。可说「腾出 10 GB」或「保留开发环境」，其他问题请切回 AI 助手。"
                    .into(),
            );
            return true;
        };
        if !edit.warnings.is_empty() {
            self.insights.dialogue.error = Some(format!(
                "{}。请修改后再试，本次未更新方案。",
                edit.warnings.join("；")
            ));
            return true;
        }
        if let Some(letter) = edit.drive
            && !self.tree.as_ref().is_some_and(|t| {
                t.is_drive_root
                    && t.root_path
                        .to_string_lossy()
                        .starts_with([letter, letter.to_ascii_lowercase()])
            })
        {
            self.insights.dialogue.scan = self
                .drives
                .iter()
                .find(|d| d.letter.eq_ignore_ascii_case(&letter))
                .map(|d| (d.root.clone(), text.to_owned()));
            self.insights.dialogue.error = Some(if self.insights.dialogue.scan.is_some() {
                format!("需要先扫描 {letter}:。不会使用其他扫描范围的数据。")
            } else {
                format!("未找到 {letter}:，请确认盘符。")
            });
            return true;
        }
        let Some(tree) = &self.tree else {
            self.insights.dialogue.error =
                Some("请选择并扫描磁盘，或指定盘符，例如「帮我给 C 盘腾出 10 GB」。".into());
            return true;
        };
        let root = if edit.drive.is_some() {
            tree.root
        } else if active {
            self.insights.dialogue.scope.unwrap_or(self.view_root)
        } else {
            self.view_root
        };
        let old = self.insights.defaults();
        let old_root = self.insights.dialogue.scope.unwrap_or(root);
        self.insights
            .merge(&edit, self.persisted.prefs.planning.as_ref());
        if !self
            .insights
            .goal
            .trim()
            .parse::<f64>()
            .is_ok_and(|v| v > 0. && v <= 1_000_000.)
        {
            self.insights.apply_defaults(&old);
            self.insights.dialogue.error =
                Some("目标容量无效，请输入 0 到 100 万 GB 之间的数值。".into());
            return true;
        }
        self.insights.dialogue.undo = self.insights.plan.is_some().then_some((old, old_root));
        if self.assistant.question.trim() == text {
            self.assistant.question.clear();
        }
        self.insights.request.clear();
        self.build_plan(root, edit.alternate, text.to_owned());
        if let Some(plan) = &self.insights.plan {
            let turns = &mut self.insights.dialogue.turns;
            turns.push((
                text.chars().take(240).collect(),
                format!(
                    "{} 项 · 可处理 {}",
                    plan.result.indices.len(),
                    format_bytes(plan.result.total)
                ),
            ));
            if turns.len() > 6 {
                turns.remove(0);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adjustments_inherit_constraints_and_only_explicit_defaults_survive() {
        let mut state = Insights::from_defaults(None);
        let names = knowledge::software_names();
        for (turn, active) in [
            (
                "我的 C 盘快满了，帮我腾出 30GB，微信聊天记录不能动，开发环境也不能影响",
                false,
            ),
            ("AI 模型也别动，换个方案", true),
            ("改为 5GB，保留最近 14 天", true),
        ] {
            let edit = conversation::parse(turn, active, &names).unwrap();
            assert!(edit.warnings.is_empty(), "{edit:?}");
            state.merge(&edit, None);
        }
        assert!(state.keep_development && state.keep_models);
        assert_eq!(state.goal, "5");
        assert_eq!(state.keep_days, 14);
        assert!(state.keep_software.iter().any(|name| name.contains("微信")));
        let defaults = state.defaults();
        let saved = Insights::from_defaults(Some(&defaults));
        assert_eq!(saved.retained(), state.retained());
        assert!(saved.plan.is_none() && saved.dialogue.turns.is_empty());
        state.merge(
            &Edit {
                reset: true,
                ..Default::default()
            },
            None,
        );
        assert!(state.retained().is_empty());
        assert_eq!(state.goal, "10");
    }
}
