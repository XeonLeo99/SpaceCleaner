use super::*;
pub(crate) mod evidence;
mod focus;
mod prompt;
use focus::Focus;
use prompt::{prepare, remap};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use space_ai::client::{Cancel, stream_answer};
use std::{collections::BTreeMap, path::Path, time::Instant};

const HISTORY: &str = "analysis.dat";
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Report {
    #[serde(skip)]
    pub local_only: bool,
    #[serde(skip)]
    pub evidence: Option<Arc<evidence::Evidence>>,
    #[serde(skip)]
    scan_time: Option<i64>,
    #[serde(skip)]
    period_days: Option<u32>,
    #[serde(default)]
    pub suggestion_status: space_ai::client::SuggestionStatus,
    #[serde(default)]
    pub unmatched: usize,
    #[serde(default)]
    pub chat: bool,
    pub path: PathBuf,
    pub single: bool,
    pub question: String,
    pub answer: String,
    pub meta: String,
    pub time: i64,
    pub goal: u64,
    pub hits: Vec<space_ai::client::AiSuggestion>,
    pub blocked: usize,
    pub context: Vec<(String, String)>,
    #[serde(default)]
    pub selected: Vec<PathBuf>,
    #[serde(default)]
    pub only_safe: bool,
    #[serde(default)]
    pub is_audit: bool,
    #[serde(skip)]
    allowed: Option<HashSet<PathBuf>>,
    #[serde(skip)]
    policy: Option<space_ai::planner::Constraints>,
    #[serde(skip)]
    partial: bool,
    #[serde(skip)]
    growth_span: Option<i64>,
    #[serde(default)]
    pub shared: bool,
    #[serde(default)]
    pub verified_bytes: u64,
    #[serde(default)]
    pub verified_count: usize,
    provider: String,
    #[serde(skip)]
    generation: u64,
}

impl Report {
    pub(crate) fn review_rank(&self, item: &SelectableCleanupItem) -> Option<usize> {
        let mut matches = self
            .hits
            .iter()
            .enumerate()
            .filter(|(_, s)| Path::new(&s.path) == Path::new(&item.path));
        let (rank, s) = matches.next()?;
        if matches.next().is_some() || s.tier != item.tier {
            return None;
        }
        (s.action == "manual" && (item.manual_file() || item.focused_review())
            || (s.action == "backup_clean" && item.action == CleanupActionKind::BackupAndClean)
            || (s.action == "move_junction"
                && matches!(
                    item.action,
                    CleanupActionKind::BackupAndClean
                        | CleanupActionKind::PurgeBuildCache
                        | CleanupActionKind::MoveAndJunction
                ))
            || (s.action == "clear_build_cache"
                && item.action == CleanupActionKind::PurgeBuildCache))
            .then_some(rank)
    }
    pub(super) fn accepts(
        &self,
        item: &SelectableCleanupItem,
        inv: Option<&Arc<insights::Inventory>>,
    ) -> bool {
        if !self.permits(Path::new(&item.path))
            || self.only_safe && item.tier != RiskTier::Tier0Safe
        {
            return false;
        }
        self.policy.as_ref().is_none_or(|policy| {
            !(policy.keep_models
                && inv
                    .and_then(|v| v.models.get(item.node as usize))
                    .copied()
                    .unwrap_or(true))
                && space_ai::planner::allows(&item.as_candidate(0, inv), policy)
        })
    }

    pub(crate) fn permits(&self, path: &Path) -> bool {
        (self.selected.is_empty() || self.selected.iter().any(|scope| path.starts_with(scope)))
            && self
                .allowed
                .as_ref()
                .is_none_or(|paths| paths.contains(path))
    }
}

pub(crate) struct Prompt {
    pub system: String,
    pub content: String,
    paths: BTreeMap<String, String>,
}
impl Prompt {
    pub fn tokens(&self) -> u64 {
        ((self.system.len() + self.content.len()) as u64).div_ceil(3)
    }
}

pub(crate) enum Event {
    Inspected(u64, Arc<evidence::Evidence>),
    Ready(u64, Prompt, bool, Option<Arc<evidence::Evidence>>),
    Delta(u64, String),
    Done(u64, Box<ProviderConfig>, Result<AiAnalysisResult, String>),
}

pub(crate) enum Intent {
    Inspect,
    Diagnose,
    FromChat,
    Ask { follow: bool, preview: bool },
    Batch,
    Software(Vec<u32>),
    Plan(u64),
    Retry,
}

#[derive(Default)]
pub(crate) struct Assistant {
    pub history: Vec<Report>,
    pub history_open: bool,
    pub current: Option<Report>,
    pub preview: Option<Prompt>,
    pub question: String,
    pub expanded: bool,
    pub partial: String,
    pub error: Option<String>,
    pub generation: u64,
    pub preview_first: bool,
    pub local_review: Vec<usize>,
    pub show_build_items: bool,
    pub dismissed: Vec<(usize, bool)>,
    pub filtered: usize,
}
impl Assistant {
    pub fn load() -> Self {
        Self {
            history: read_private(HISTORY).unwrap_or_default(),
            ..Self::default()
        }
    }
    pub fn reset_view(&mut self) {
        self.preview = None;
        self.expanded = false;
        self.history_open = false;
        self.partial.clear();
        self.error = None;
        self.current = None;
        self.filtered = 0;
        self.local_review.clear();
        self.show_build_items = false;
        self.dismissed.clear();
    }
}

impl SpaceCleanerApp {
    pub(crate) fn save_preferences(&mut self) {
        if let Err(e) = save_config(&self.persisted) {
            self.set_notice(format!("偏好保存失败：{e}"));
        }
    }
    pub(crate) fn configured(&self) -> bool {
        let p = &self.persisted.provider;
        !p.model.is_empty() && p.endpoint(&self.saved_key).is_ok()
    }
    pub(crate) fn analyze(&mut self, id: u32, single: bool) {
        let question = if single {
            "这里哪些可以清理？能腾出多少空间？"
        } else {
            "哪些文件最占空间？先清理什么最划算？"
        };
        self.request(id, single, question.into(), Intent::Diagnose);
    }
    pub(crate) fn inspect_local(&mut self, id: u32) {
        let single = self.tree.as_ref().is_some_and(|tree| id != tree.root);
        self.request(
            id,
            single,
            "本地诊断 · 文件组成、处理清单与影响".into(),
            Intent::Inspect,
        );
    }
    pub(crate) fn ask(&mut self, preview: bool) {
        let question = self.assistant.question.trim().to_owned();
        if self.insights.dialogue.open && question.is_empty() {
            self.set_notice("请先输入目标或保留条件");
            return;
        }
        let pinned = self.show_result && self.analysis_target.is_some();
        let (id, single) = if let Some(target) = self.analysis_target.as_ref().filter(|_| pinned) {
            let Some(id) = target.node else {
                self.set_notice("旧扫描报告只读，请切换到当前选中项");
                return;
            };
            (id, target.single)
        } else {
            let id = self.selected_node.unwrap_or(self.view_root);
            (id, id != self.view_root)
        };
        if !question.is_empty() && self.local_message(&question, false) {
            return;
        }
        let question = if question.is_empty() && preview {
            "分析空间占用和可清理项目".into()
        } else {
            question
        };
        if question.is_empty() {
            self.set_notice("请输入问题");
            return;
        }
        self.request(
            id,
            single,
            question,
            Intent::Ask {
                follow: pinned,
                preview,
            },
        );
    }
    pub(crate) fn retry_analysis(&mut self) {
        if let (Some(id), Some(r)) = (
            self.analysis_target.as_ref().and_then(|t| t.node),
            self.assistant.current.clone(),
        ) {
            self.request(id, r.single, r.question, Intent::Retry);
        }
    }
    pub(crate) fn suggest_from_chat(&mut self) {
        if let Some(target) = &self.analysis_target
            && let Some(id) = target.node
        {
            self.request(
                id,
                target.single,
                "按刚才的要求生成清理建议。".into(),
                Intent::FromChat,
            );
        }
    }
    pub(crate) fn request(&mut self, id: u32, single: bool, question: String, intent: Intent) {
        self.context_menu = None;
        self.show_inspector = true;
        if self.cleanup_busy || self.stale_tree || self.active_scan.is_some() || self.tree.is_none()
        {
            self.set_notice("请先完成扫描");
            return;
        }
        if self.ai_progress.is_some() {
            self.assistant.history_open = false;
            self.show_result = true;
            self.set_notice("已有分析进行中");
            return;
        }
        let tree = self.tree.clone().unwrap();
        let vals = self.full_values.clone().unwrap();
        if tree.nodes.get(id as usize).is_none_or(|n| n.is_pseudo()) {
            self.set_notice("请选择真实文件或目录");
            return;
        }
        let path = tree.path_of(id);
        let provider = &self.persisted.provider;
        let profile = format!("{}|{}", tariff(provider), provider.reasoning_effort.label());
        let follow = matches!(intent, Intent::Ask { follow: true, .. } | Intent::FromChat);
        let prev = self.assistant.current.as_ref().filter(|_| {
            self.analysis_target.as_ref().and_then(|t| t.node) == Some(id)
                && (follow || matches!(intent, Intent::Retry))
        });
        let selection = if let Some(r) = prev {
            r.selected
                .iter()
                .filter_map(|p| tree.find_node_by_path(p))
                .collect::<Vec<_>>()
        } else if matches!(intent, Intent::Batch) {
            self.explorer.multi.iter().copied().collect::<Vec<_>>()
        } else if let Intent::Software(ids) = &intent {
            ids.clone()
        } else if matches!(intent, Intent::Plan(_)) {
            let Some(plan) = &self.insights.plan else {
                return;
            };
            plan.result
                .indices
                .iter()
                .take(20)
                .filter_map(|&i| self.cleanup_items.get(i).map(|c| c.node))
                .collect()
        } else {
            vec![]
        };
        if prev.is_some_and(|r| r.selected.len() != selection.len())
            || selection
                .iter()
                .any(|&i| tree.nodes.get(i as usize).is_none_or(|n| n.is_pseudo()))
            || (selection.is_empty()
                && matches!(
                    intent,
                    Intent::Batch | Intent::Software(_) | Intent::Plan(_)
                ))
        {
            self.set_notice("分析项目已变化，请重新选择");
            return;
        }
        if selection.len() > 20 {
            self.set_notice("一次最多分析 20 项");
            return;
        }
        let preview = matches!(intent, Intent::Ask { preview: true, .. })
            || self.assistant.preview_first
            || prev.is_some_and(|r| r.provider != profile);
        // Built-in wording such as “列出应保留的内容” is not a user exclusion.
        // Follow-ups/retries inherit the previously frozen allowlist below.
        let mut policy = self.constraints(
            if matches!(intent, Intent::Ask { .. }) {
                &question
            } else {
                ""
            },
            0,
            2,
        );
        let constrained = policy.keep_days > 0
            || policy.excluded.iter().any(|path| path == &tree.root_path)
            || policy.keep_development
            || policy.keep_models
            || !policy.keep_software.is_empty();
        if matches!(intent, Intent::Diagnose)
            && !question.contains("增长")
            && !constrained
            && let Some(idx) = self.assistant.history.iter().position(|r| {
                r.generation != 0
                    && r.generation == self.assistant.generation
                    && r.evidence.is_some()
                    && r.allowed.is_none()
                    && r.policy.is_none()
                    && !r.chat
                    && r.selected.is_empty()
                    && r.provider == profile
                    && r.path == path
                    && r.single == single
                    && r.question == question
                    && r.context.is_empty()
                    && r.shared == self.persisted.prefs.share_paths
            })
        {
            self.open_report(idx);
            self.set_notice("已复用本次扫描的分析结果");
            return;
        }
        if !matches!(intent, Intent::Inspect) && !preview && !self.configured() {
            self.open_settings();
            self.set_settings_notice(true, "请先选择 AI 服务和模型");
            return;
        }
        let mut context = Vec::new();
        if let Some(r) = prev.filter(|r| !r.shared || self.persisted.prefs.share_paths) {
            context = r.context.clone();
            if follow {
                context.push((r.question.clone(), r.answer.chars().take(2400).collect()));
            }
            if context.len() > 4 {
                context.remove(0);
            }
        }
        let goal = if let Intent::Plan(bytes) = intent {
            bytes
        } else {
            prev.map_or(0, |r| r.goal)
        };
        let only_safe = prev.map_or(
            goal > 0
                && self
                    .insights
                    .plan
                    .as_ref()
                    .is_some_and(|p| p.policy.strategy == 0),
            |r| r.only_safe,
        );
        let mut allowed = prev.and_then(|r| r.allowed.clone());
        if let Some(e) = prev.and_then(|r| r.evidence.as_ref()).filter(|e| e.growth) {
            allowed = Some(
                e.candidates
                    .iter()
                    .map(|c| PathBuf::from(&c.path))
                    .collect(),
            );
        }
        if goal > 0 {
            allowed = Some(selection.iter().map(|&node| tree.path_of(node)).collect());
        }
        if policy.keep_days > 0 && self.insights.inventory.is_none() {
            self.set_notice("正在核对文件修改时间，请稍后再试");
            return;
        }
        // A focused scan can find files that never made the whole-disk top N.
        // Freeze the actual constraints, not the paths of that initial shortlist.
        if let Some(prior) = prev.and_then(|r| r.policy.as_ref()) {
            policy.keep_models |= prior.keep_models;
            policy.keep_development |= prior.keep_development;
            policy.keep_days = policy.keep_days.max(prior.keep_days);
            policy.now = policy.now.min(prior.now);
            policy
                .keep_software
                .extend(prior.keep_software.iter().cloned());
            policy.keep_software.sort_unstable();
            policy.keep_software.dedup();
            policy.excluded.extend(prior.excluded.iter().cloned());
            policy.excluded.sort_unstable();
            policy.excluded.dedup();
        }
        let policy = (constrained || prev.is_some_and(|r| r.policy.is_some())).then_some(policy);
        let report = Report {
            local_only: matches!(intent, Intent::Inspect),
            period_days: Some(if matches!(intent, Intent::Ask { .. }) {
                trends::LocalQuery::window(&question).unwrap_or(self.trends.days)
            } else {
                prev.and_then(|r| r.period_days).unwrap_or(self.trends.days)
            }),
            scan_time: Some(self.trends.time),
            allowed,
            policy,
            partial: self.period_data().1 > 0 || self.scan_errors.total > 0,
            chat: goal > 0
                || (matches!(intent, Intent::Ask { .. }) && !focus::needs_diagnosis(&question))
                || (matches!(intent, Intent::Retry) && prev.is_some_and(|r| r.chat)),
            path,
            single,
            is_audit: (matches!(intent, Intent::Diagnose)
                && question
                    == space_ai::client::effective_audit_prompt(&self.persisted.prefs.prompt))
                || (matches!(intent, Intent::Retry) && prev.is_some_and(|r| r.is_audit)),
            question,
            goal,
            context,
            only_safe,
            shared: self.persisted.prefs.share_paths,
            selected: selection.iter().map(|&node| tree.path_of(node)).collect(),
            provider: profile,
            generation: self.assistant.generation,
            ..Default::default()
        };
        self.invalidate_analysis();
        self.show_inspector = true;
        self.insights.dialogue.open = false;
        self.assistant.history_open = false;
        self.assistant.expanded = true;
        self.active_field = ActiveField::None;
        self.assistant.current = Some(report.clone());
        self.analysis_target = Some(AnalysisTarget {
            node: Some(id),
            single,
        });
        self.show_result = true;
        let cancel = Cancel::default();
        self.ai_progress = Some(AiProgressState {
            detail: "正在整理本地扫描数据".into(),
            started: Instant::now(),
            cancel: cancel.clone(),
        });
        let tx = self.async_tx.clone();
        let seq = self.analysis_id;
        let prefs = self.persisted.prefs.clone();
        let local_items = self.cleanup_items.clone();
        let inventory = self.insights.inventory.clone();
        let growth = Focus::from(&report) == Focus::Growth && selection.is_empty();
        let days = report.period_days.unwrap_or(self.trends.days);
        let load_period =
            growth && days != 0 && (self.trends.days != days || self.trends.comparison.is_none());
        let time = self.trends.time;
        let elevated = self.elevated;
        let mut report = report;
        let changes = if growth && days == 0 {
            report.growth_span = self.prev_snapshot_time.map(|t| time.saturating_sub(t));
            focus::select_growth(&self.changes, &tree.root_path, &report.path)
        } else if growth && !load_period {
            report.growth_span = self.period_data().0.map(|t| time.saturating_sub(t));
            focus::select_growth(self.period_data().2, &tree.root_path, &report.path)
        } else {
            Vec::new()
        };
        std::thread::spawn(move || {
            let changes = if load_period {
                match space_core::history::period_baseline(&tree.root_path, elevated, time, days) {
                    Ok(Some(prev)) => {
                        report.growth_span = Some(time.saturating_sub(prev.time));
                        report.partial |= !prev.incomplete.is_empty();
                        focus::select_growth(
                            &compute_changes(&tree, &vals, &prev),
                            &tree.root_path,
                            &report.path,
                        )
                    }
                    _ => Vec::new(),
                }
            } else {
                changes
            };
            if cancel.stopped() {
                return;
            }
            if !report.chat {
                let blocked = prefs
                    .protected
                    .iter()
                    .chain(&prefs.ignored)
                    .cloned()
                    .collect::<Vec<_>>();
                let evidence = evidence::Evidence::collect(
                    &tree,
                    &vals,
                    id,
                    &report,
                    &selection,
                    &changes,
                    &blocked,
                    inventory.as_ref(),
                );
                let evidence = Arc::new(evidence);
                if report.local_only {
                    if !cancel.stopped() {
                        let _ = tx.send(AsyncAiMsg::Analysis(Box::new(Event::Inspected(
                            seq, evidence,
                        ))));
                    }
                    return;
                }
                report.evidence = Some(evidence);
            }
            let prompt = prepare(
                &tree,
                &vals,
                id,
                &report,
                changes,
                &prefs,
                &selection,
                &local_items,
            );
            if !cancel.stopped() {
                let _ = tx.send(AsyncAiMsg::Analysis(Box::new(Event::Ready(
                    seq,
                    prompt,
                    preview,
                    report.evidence,
                ))));
            }
        });
    }
    pub(crate) fn submit_prompt(&mut self) {
        if self.ai_progress.is_some()
            || self.active_scan.is_some()
            || self.stale_tree
            || self.cleanup_busy
        {
            return;
        }
        if !self.configured() {
            self.open_settings();
            return;
        }
        let Some(prompt) = self.assistant.preview.take() else {
            return;
        };
        let p = self.persisted.provider.clone();
        let key = self.saved_key.clone();
        if p.budget_limit.is_some_and(|limit| limit > 0.) && !p.pricing.enabled {
            self.assistant.preview = Some(prompt);
            self.set_notice("已设置金额预算，请在费用估算中确认当前模型费率，或将预算设为 0");
            return;
        }
        let estimated_input = prompt.tokens() as f64 * p.pricing.input_per_million / 1_000_000.;
        if p.budget_limit.is_some_and(|limit| {
            limit > 0. && self.persisted.spent_total + estimated_input >= limit
        }) {
            self.assistant.preview = Some(prompt);
            self.set_notice("剩余预算不足，请检查模型价格或预算");
            return;
        }
        if self
            .assistant
            .current
            .as_ref()
            .is_some_and(|r| r.question.ends_with(self.assistant.question.trim()))
        {
            self.assistant.question.clear();
        }
        self.active_field = ActiveField::None;
        let cancel = Cancel::default();
        self.ai_progress = Some(AiProgressState {
            detail: format!("{} · 约 {}", p.model, format_tokens(prompt.tokens())),
            started: Instant::now(),
            cancel: cancel.clone(),
        });
        let seq = self.analysis_id;
        let tx = self.async_tx.clone();
        std::thread::spawn(move || {
            let result =
                stream_answer(&p, &key, &prompt.system, &prompt.content, cancel, |delta| {
                    let _ = tx.send(AsyncAiMsg::Analysis(Box::new(Event::Delta(
                        seq,
                        delta.into(),
                    ))));
                })
                .map(|mut ans| {
                    remap(&mut ans, &prompt.paths);
                    ans
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(AsyncAiMsg::Analysis(Box::new(Event::Done(
                seq,
                Box::new(p),
                result,
            ))));
        });
    }
    pub(super) fn on_assistant_event(&mut self, event: Event) {
        match event {
            Event::Inspected(id, evidence) if id == self.analysis_id => {
                self.ai_progress = None;
                if self
                    .analysis_target
                    .as_ref()
                    .is_none_or(|t| t.node.is_none())
                {
                    self.assistant.error = Some("扫描已切换，请重新诊断当前目录".into());
                    return;
                }
                if let Some(r) = &mut self.assistant.current {
                    r.evidence = Some(evidence);
                    r.meta = "本机扫描 · 0 Token".into();
                }
                self.sync_report();
                self.set_notice("本地诊断完成");
            }
            Event::Ready(id, p, preview, evidence) if id == self.analysis_id => {
                self.ai_progress = None;
                if self
                    .analysis_target
                    .as_ref()
                    .is_none_or(|t| t.node.is_none())
                {
                    self.assistant.error = Some("扫描已切换，请重新分析".into());
                    return;
                }
                if let Some(r) = &mut self.assistant.current {
                    r.evidence = evidence;
                }
                self.assistant.preview = Some(p);
                if !preview
                    && !self.show_settings
                    && self.assistant.current.as_ref().is_some_and(|r| {
                        r.provider
                            == format!(
                                "{}|{}",
                                tariff(&self.persisted.provider),
                                self.persisted.provider.reasoning_effort.label()
                            )
                    })
                {
                    self.submit_prompt();
                }
            }
            Event::Delta(id, delta) if id == self.analysis_id => {
                self.assistant.partial.push_str(&delta)
            }
            Event::Done(id, p, res) => {
                if let Ok(ans) = &res {
                    let task_label = if id == self.analysis_id {
                        self.assistant.current.as_ref().map_or("空间分析", |r| {
                            if r.chat {
                                "AI 问答"
                            } else if r.question.contains("体检") {
                                "AI 深度体检"
                            } else {
                                "目录诊断"
                            }
                        })
                    } else {
                        "空间分析"
                    };
                    self.bill(&p, ans.usage, task_label);
                }
                if id != self.analysis_id {
                    return;
                }
                self.ai_progress = None;
                self.assistant.partial.clear();
                let ans = match res {
                    Ok(ans) => ans,
                    Err(e) => {
                        self.assistant.error = Some(e);
                        self.sync_report();
                        return;
                    }
                };
                let Some(r) = self.assistant.current.as_mut() else {
                    return;
                };
                r.answer = ans.summary_markdown;
                r.time = now_unix_secs();
                r.blocked = ans.blocked_redline_count;
                r.suggestion_status = ans.suggestion_status;
                r.unmatched = ans.unmatched;
                if !r.chat {
                    r.hits = ans.suggestions;
                }
                r.meta = format!(
                    "{} · {:.1}s · {}{}",
                    p.model,
                    ans.usage.duration_ms.unwrap_or_default() as f64 / 1000.,
                    if ans.usage.estimated { "约 " } else { "" },
                    format_tokens(ans.usage.total_tokens()),
                );
                if let Some(price) = ans.usage.estimate_cost(&p.pricing) {
                    r.meta
                        .push_str(&format!(" · 估算 {}{price:.6}", p.currency.symbol()));
                }
                self.sync_report();
                let report = self.assistant.current.as_mut().unwrap();
                report.verified_count = self.ai_matches.len();
                report.verified_bytes = self
                    .cleanup_items
                    .iter()
                    .filter(|i| self.ai_matches.contains(&i.path))
                    .map(|i| i.bytes)
                    .sum();
                self.assistant.history.insert(0, report.clone());
                self.assistant.history.truncate(30);
                if self
                    .analysis_target
                    .as_ref()
                    .is_some_and(|t| t.node.is_none())
                {
                    self.set_notice("上次扫描的报告已完成 · 只读");
                } else if self.assistant.current.as_ref().is_some_and(|r| r.chat) {
                    self.set_notice("AI 已回复");
                } else if self.ai_matches.is_empty() {
                    self.set_notice(if self.assistant.local_review.is_empty() {
                        "分析完成 · 已列出占用来源与处理结论"
                    } else {
                        "分析完成 · 已列出可逐项复核的项目"
                    });
                } else {
                    self.set_notice(format!(
                        "分析完成 · {} 项通过低风险核验",
                        self.ai_matches.len()
                    ));
                }
                self.save_reports();
            }
            _ => {}
        }
    }
    fn bill(&mut self, p: &ProviderConfig, usage: space_ai::quota::TokenUsage, task_label: &str) {
        let id = account(p);
        let price = usage.estimate_cost(&p.pricing);
        if id == account(&self.persisted.provider) {
            self.quota.record_request(
                p.id.clone(),
                p.model.clone(),
                task_label,
                usage,
                &p.pricing,
                now_unix_secs(),
            );
            self.persisted.spent_total += price.unwrap_or_default();
            self.persisted.prefs.budgets.insert(
                id,
                (
                    self.persisted.provider.budget_limit.unwrap_or_default(),
                    self.persisted.spent_total,
                ),
            );
        } else if let Some(price) = price {
            self.persisted.prefs.budgets.entry(id).or_default().1 += price;
        }
        self.persisted
            .recent_records
            .push(space_ai::quota::RequestRecord {
                provider_id: p.id.clone(),
                model: p.model.clone(),
                timestamp_secs: now_unix_secs(),
                currency: p.currency,
                usage,
                estimated_cost: price,
                label: task_label.into(),
            });
        self.persisted.trim_records();
        self.save_preferences();
    }
    pub(crate) fn save_reports(&mut self) {
        if let Err(e) = write_private(HISTORY, &self.assistant.history) {
            self.set_notice(format!("历史保存失败：{e}"));
        }
    }
    fn sync_report(&mut self) {
        if let (Some(id), Some(report)) = (
            self.analysis_target.as_ref().and_then(|t| t.node),
            &self.assistant.current,
        ) && !report.chat
        {
            self.ai_blocked_redlines = report.blocked;
            if let Some(e) = report.evidence.clone() {
                self.merge_local_findings(id, &e);
            }
            // Auto-expand categories touched by AI findings in Cleanup Center.
            for item in &self.cleanup_items {
                let touched = self.ai_matches.iter().any(|p| p == &item.path)
                    || self.ai_manual.contains(&item.node)
                    || self.explorer.ai.contains(&item.node);
                if touched {
                    self.open_clean_groups
                        .insert(smart_clean::CleanGroup::of(item));
                }
            }
        }
        self.assistant.expanded = true;
    }
    pub(crate) fn open_report(&mut self, idx: usize) {
        if self.ai_progress.is_some() {
            self.set_notice("请先完成或停止当前分析");
            return;
        }
        let Some(r) = self.assistant.history.get(idx).cloned() else {
            return;
        };
        self.invalidate_analysis();
        self.insights.dialogue.open = false;
        let node = self
            .tree
            .as_ref()
            .filter(|_| r.generation != 0 && r.generation == self.assistant.generation)
            .and_then(|t| t.find_node_by_path(&r.path));
        self.analysis_target = Some(AnalysisTarget {
            node,
            single: r.single,
        });
        self.assistant.current = Some(r);
        self.show_result = true;
        self.sync_report();
    }
}
