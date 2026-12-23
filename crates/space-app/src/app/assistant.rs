use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use space_ai::client::{CHAT_PROMPT, Cancel, stream_answer, system_prompt};
use std::{collections::BTreeMap, path::Path, time::Instant};

const HISTORY: &str = "analysis.dat";
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Report {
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
    pub shared: bool,
    #[serde(default)]
    pub verified_bytes: u64,
    #[serde(default)]
    pub verified_count: usize,
    provider: String,
    #[serde(skip)]
    generation: u64,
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
    Ready(u64, Prompt, bool),
    Delta(u64, String),
    Done(u64, Box<ProviderConfig>, Result<AiAnalysisResult, String>),
}

pub(crate) enum Intent {
    Diagnose,
    FromChat,
    Ask { follow: bool, preview: bool },
    Batch,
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
    pub goal: String,
    pub preference: usize,
    pub planning: bool,
    pub expanded: bool,
    pub partial: String,
    pub error: Option<String>,
    pub generation: u64,
    pub preview_first: bool,
    pub manual_bytes: u64,
}
impl Assistant {
    pub fn load() -> Self {
        Self {
            history: read_private(HISTORY).unwrap_or_default(),
            goal: "10".into(),
            ..Self::default()
        }
    }
    pub fn reset_view(&mut self) {
        self.preview = None;
        self.expanded = false;
        self.planning = false;
        self.history_open = false;
        self.partial.clear();
        self.error = None;
        self.current = None;
        self.manual_bytes = 0;
    }
}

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

fn prepare(
    tree: &Tree,
    vals: &Values,
    id: u32,
    report: &Report,
    changes: Vec<FolderChange>,
    prefs: &space_ai::store::Preferences,
    selection: &[u32],
) -> Prompt {
    let mut blocked = prefs.protected.clone();
    blocked.extend(prefs.ignored.clone());
    let mut paths = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut remaining = if !selection.is_empty() {
        5200usize
    } else if report.chat {
        1100
    } else {
        3600
    };
    let mut rows = Vec::new();
    let mut add = |path: PathBuf, bytes: u64, kind: &str, delta: Option<i64>| {
        if !seen.insert(path.clone()) {
            return;
        }
        let mut row = json!({"path":path,"B":bytes,"类型":kind});
        if let Some(delta) = delta {
            row["变化B"] = json!(delta);
        }
        if let Some(rule) = classify_path(&path)
            && rule.tier != RiskTier::Redline
        {
            row["类别"] = json!(rule.title);
        }
        alias_paths(&mut row, &mut paths, prefs.share_paths, &blocked);
        let key = row["path"].as_str().unwrap_or_default();
        if key == "[受保护]" && kind != "目标" && kind != "选中" {
            return;
        }
        let len = row.to_string().len() + 1;
        if len > remaining && !matches!(kind, "目标" | "选中") {
            paths.remove(key);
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
            None,
        );
    }
    if !report.single && selection.is_empty() {
        let root = tree.path_of(id);
        for (path, change) in changes
            .iter()
            .map(|c| (tree.root_path.join(&c.rel_path), c))
            .filter(|(p, _)| p.starts_with(&root))
            .take(if report.chat { 2 } else { 4 })
        {
            add(path, change.now_bytes, "目录", Some(change.delta_bytes));
        }
    }
    if report.chat {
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
    } else {
        for &node in targets {
            let rules = space_ai::rules::quick_scan_subtree(
                tree,
                vals,
                node,
                if report.single { 1 << 20 } else { 10 << 20 },
            );
            let limit = if selection.is_empty() { 6 } else { 1 };
            for candidate in rules
                .tier0
                .iter()
                .take(limit)
                .chain(rules.tier1.iter().take(limit / 2))
                .chain(rules.tier2.iter().take(limit / 2))
            {
                add(
                    PathBuf::from(&candidate.path),
                    candidate.bytes,
                    "候选",
                    None,
                );
            }
            let top = if selection.is_empty() { 6 } else { 1 };
            for (dir, size) in tree.top_largest_dirs(node, vals, 1, top) {
                add(tree.path_of(dir), size, "目录", None);
            }
            for (file, size) in tree.top_largest_files(node, SizeMode::OnDisk, top) {
                add(tree.path_of(file), size, "文件", None);
            }
        }
    }
    let mut data = json!({"项目":rows});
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
            CHAT_PROMPT.into()
        } else {
            system_prompt(report.single)
        },
        content,
        paths,
    }
}

fn remap(answer: &mut AiAnalysisResult, paths: &BTreeMap<String, String>) {
    answer.suggestions.retain_mut(|s| {
        let Some(path) = paths.get(&s.path) else {
            return false;
        };
        s.path = path.clone();
        true
    });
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
            "这个项目是什么？能否清理，有什么影响？"
        } else {
            "诊断空间占用，按收益与风险推荐清理顺序。"
        };
        self.request(id, single, question.into(), Intent::Diagnose);
    }
    pub(crate) fn ask(&mut self, preview: bool) {
        let question = self.assistant.question.trim().to_owned();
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
    pub(crate) fn plan(&mut self) {
        let Some(gb) = self
            .assistant
            .goal
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n > 0. && *n <= 1_000_000.)
        else {
            self.set_notice("请输入有效的目标容量（GB）");
            return;
        };
        let pref = [
            "保守，仅低风险缓存",
            "均衡，另列可再生成数据",
            "深度，另列需人工核实项目",
        ][self.assistant.preference];
        let question = format!(
            "目标腾出 {gb} GB。偏好：{pref}。保留个人文件、源代码、游戏存档，按优先级列出方案。{}",
            self.assistant.question.trim()
        );
        self.request(
            self.view_root,
            false,
            question,
            Intent::Plan((gb * 1073741824.) as u64),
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
        if tree.nodes[id as usize].is_pseudo() {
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
        } else {
            vec![]
        };
        if selection.len() > 20 {
            self.set_notice("一次最多分析 20 项");
            return;
        }
        let preview = matches!(intent, Intent::Ask { preview: true, .. })
            || self.assistant.preview_first
            || prev.is_some_and(|r| r.provider != profile);
        if matches!(intent, Intent::Diagnose)
            && let Some(idx) = self.assistant.history.iter().position(|r| {
                r.generation == self.assistant.generation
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
        if !preview && !self.configured() {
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
        let only_safe = prev.map_or(goal > 0 && self.assistant.preference == 0, |r| r.only_safe);
        let report = Report {
            chat: matches!(intent, Intent::Ask { .. })
                || (matches!(intent, Intent::Retry) && prev.is_some_and(|r| r.chat)),
            path,
            single,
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
        let changes = if single || !selection.is_empty() {
            Vec::new()
        } else {
            self.changes
                .iter()
                .filter(|c| {
                    id == tree.root || tree.root_path.join(&c.rel_path).starts_with(&report.path)
                })
                .take(4)
                .cloned()
                .collect()
        };
        std::thread::spawn(move || {
            let prompt = prepare(&tree, &vals, id, &report, changes, &prefs, &selection);
            if !cancel.stopped() {
                let _ = tx.send(AsyncAiMsg::Analysis(Box::new(Event::Ready(
                    seq, prompt, preview,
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
            Event::Ready(id, p, preview) if id == self.analysis_id => {
                self.ai_progress = None;
                if self
                    .analysis_target
                    .as_ref()
                    .is_none_or(|t| t.node.is_none())
                {
                    self.assistant.error = Some("扫描已切换，请重新分析".into());
                    return;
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
                    self.bill(&p, ans.usage);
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
                        return;
                    }
                };
                let Some(r) = self.assistant.current.as_mut() else {
                    return;
                };
                r.answer = ans.summary_markdown;
                r.time = now_unix_secs();
                r.blocked = ans.blocked_redline_count;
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
    fn bill(&mut self, p: &ProviderConfig, usage: space_ai::quota::TokenUsage) {
        let id = account(p);
        let price = usage.estimate_cost(&p.pricing);
        if id == account(&self.persisted.provider) {
            self.quota.record_request(
                p.id.clone(),
                p.model.clone(),
                "空间分析",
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
                label: "空间分析".into(),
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
            self.accept_suggestions(id, report.hits.clone());
        }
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

#[cfg(test)]
mod tests {
    use super::*;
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
        let chat = prepare(&tree, &vals, tree.root, &report, vec![], &prefs, &[]);
        assert!(!chat.system.contains("suggestions"));
        assert!(chat.content.ends_with(&report.question));
        assert!(chat.content.contains("问题4") && !chat.content.contains("问题2"));
        assert!(chat.paths.len() <= 4);
        assert!(chat.content.len() < 3000);
        report.chat = false;
        report.context.clear();
        let diagnostic = prepare(&tree, &vals, tree.root, &report, vec![], &prefs, &[]);
        assert!(diagnostic.system.contains("suggestions"));
        assert!(diagnostic.content.len() < 3800);
        assert!(diagnostic.paths.values().any(|p| p.ends_with("CrashDumps")));
        for key in diagnostic.paths.keys() {
            assert!(diagnostic.content.contains(key));
        }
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
            summary_markdown: String::new(),
            usage: Default::default(),
            suggestions: space_ai::client::parse_and_sanitize_suggestions(&raw).0,
            blocked_redline_count: 0,
        };
        remap(&mut result, &paths);
        assert_eq!(result.suggestions.len(), 1);
        assert_eq!(result.suggestions[0].path, r"D:\Private\CrashDumps");
    }
}
