//! Period comparisons belong to the installed scan. Switching periods never
//! changes the default previous-scan baseline kept in the drive workspace.
use super::*;
use space_ai::timeline::{self, Sample};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Default)]
pub(crate) struct Trends {
    pub query: Option<LocalQuery>,
    pub home: BTreeMap<char, Vec<Sample>>,
    pub rows: Arc<Vec<Sample>>,
    pub history_error: Option<String>,
    pub period_error: Option<String>,
    pub days: u32,
    pub time: i64,
    pub loading: bool,
    pub comparison: Option<Comparison>,
    pub software: bool,
    pub hovered: Option<i64>,
    epoch: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LocalQuery {
    Impact,
    Growth { days: u32, software: bool },
}

impl LocalQuery {
    pub fn parse(text: &str) -> Option<Self> {
        let q = text.split_whitespace().collect::<String>();
        let asks = |terms: &[&str]| terms.iter().any(|term| q.contains(term));
        if asks(&[
            "解释",
            "为什么",
            "原因",
            "怎么",
            "能否",
            "方案",
            "帮我清理",
            "别动",
            "保留",
        ]) {
            return None;
        }
        if asks(&[
            "上次清理",
            "累计清理",
            "清理成效",
            "清理后",
            "累计释放",
            "总共释放",
            "一共释放",
        ]) {
            return Some(Self::Impact);
        }
        if !asks(&[
            "变化",
            "增长",
            "新增",
            "涨了",
            "变大",
            "增量",
            "增长榜",
            "占用趋势",
        ]) {
            return None;
        }
        let days = Self::window(&q)?;
        Some(Self::Growth {
            days,
            software: asks(&["软件", "应用", "程序"]),
        })
    }
    pub(super) fn window(text: &str) -> Option<u32> {
        let q = text.split_whitespace().collect::<String>();
        let asks = |terms: &[&str]| terms.iter().any(|term| q.contains(term));
        let explicit = q.split_once('天').and_then(|(s, _)| {
            s.rsplit(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u32>()
                .ok()
        });
        let days = if let Some(days) = explicit {
            if !matches!(days, 7 | 30) {
                return None;
            }
            days
        } else if asks(&["三十天", "一个月", "近一月"]) {
            30
        } else if asks(&["七天", "一周"]) {
            7
        } else if asks(&[
            "上次",
            "最近",
            "哪些目录",
            "哪个目录",
            "哪些软件",
            "哪个软件",
            "增长榜",
            "占用趋势",
        ]) {
            0
        } else {
            return None;
        };
        Some(days)
    }
}

#[derive(Default)]
pub(crate) struct Comparison {
    pub baseline: Option<i64>,
    pub excluded: usize,
    pub changes: Vec<FolderChange>,
}

pub(super) fn sample(
    tree: &Tree,
    vals: &Values,
    inv: &insights::Inventory,
    time: i64,
    partial: bool,
    incomplete: &[String],
) -> Sample {
    let space = tree.space.filter(|_| tree.is_drive_root);
    let mut coverage = BTreeMap::new();
    if !partial || !incomplete.is_empty() {
        let failed: std::collections::BTreeSet<_> = incomplete
            .iter()
            .map(|s| PathBuf::from(s.to_lowercase()))
            .collect();
        for app in &inv.usage {
            let mut paths = app
                .roots
                .iter()
                .map(|&id| tree.path_of(id))
                .collect::<Vec<_>>();
            paths.sort();
            if paths.iter().any(|p| {
                let Ok(rel) = p.strip_prefix(&tree.root_path) else {
                    return true;
                };
                let rel = PathBuf::from(rel.to_string_lossy().to_lowercase());
                rel.ancestors().any(|p| failed.contains(p))
                    || failed
                        .range(rel.clone()..)
                        .next()
                        .is_some_and(|child| child.starts_with(&rel))
            }) {
                continue;
            }
            let mut hash = DefaultHasher::new();
            paths.hash(&mut hash);
            coverage.insert(app.software.clone(), hash.finish());
        }
    }
    Sample {
        coverage,
        time,
        partial,
        used: space.map_or(vals.size[tree.root as usize], |s| s.used),
        avail: space.map(|s| s.avail),
        total: space.map(|s| s.total),
        software: inv
            .usage
            .iter()
            .map(|app| (app.software.clone(), app.bytes))
            .collect(),
    }
}

impl Trends {
    pub(super) fn install(
        &mut self,
        rows: Arc<Vec<Sample>>,
        history_error: Option<String>,
        time: i64,
    ) {
        *self = Self {
            rows,
            history_error,
            time,
            epoch: self.epoch.wrapping_add(1),
            ..Default::default()
        };
    }
    pub(crate) fn samples(&self) -> Vec<&Sample> {
        let first = self
            .time
            .saturating_sub(i64::from(if self.days == 0 { 90 } else { self.days }) * 86400);
        self.rows
            .iter()
            .filter(|s| s.time >= first && s.time <= self.time)
            .collect()
    }
    pub(crate) fn software_pair(&self) -> Option<(&Sample, &Sample)> {
        let current = self.rows.iter().find(|row| row.time == self.time)?;
        let earliest = self.time.saturating_sub(i64::from(self.days) * 86400);
        let mut prior = self
            .rows
            .iter()
            .filter(|s| (self.days == 0 || s.time >= earliest) && timeline::comparable(s, current));
        let baseline = if self.days == 0 {
            prior.next_back()
        } else {
            prior.next()
        }?;
        Some((baseline, current))
    }
}

impl SpaceCleanerApp {
    pub(super) fn load_drive_history(&self) {
        let drives = self.drives.clone();
        let elevated = self.elevated;
        let tx = self.async_tx.clone();
        std::thread::spawn(move || {
            for drive in drives {
                if let Ok(rows) = timeline::load(&drive.root, elevated)
                    && !rows.is_empty()
                {
                    let _ = tx.send(AsyncAiMsg::DriveHistory(drive.letter, rows));
                }
            }
        });
    }
    pub(crate) fn change_period(&mut self, days: u32) {
        let (Some(tree), Some(vals)) = (&self.tree, &self.full_values) else {
            return;
        };
        if self.active_scan.is_some() || !matches!(days, 0 | 7 | 30) {
            return;
        }
        let state = &mut self.trends;
        state.days = days;
        state.epoch = state.epoch.wrapping_add(1);
        state.hovered = None;
        state.period_error = None;
        state.comparison = None;
        state.loading = days != 0;
        self.changes_limit = 40;
        if days == 0 {
            return;
        }
        let (epoch, time, elevated) = (state.epoch, state.time, self.elevated);
        let tree = tree.clone();
        let vals = vals.clone();
        let tx = self.async_tx.clone();
        std::thread::spawn(move || {
            let result =
                space_core::history::period_baseline(&tree.root_path, elevated, time, days)
                    .map(|baseline| {
                        baseline.map_or_else(Comparison::default, |previous| {
                            let (excluded, changes) =
                                space_core::history::compare(&tree, &vals, &previous);
                            Comparison {
                                baseline: Some(previous.time),
                                excluded,
                                changes,
                            }
                        })
                    })
                    .map_err(|e| e.to_string());
            let _ = tx.send(AsyncAiMsg::Period(epoch, result));
        });
    }
    pub(super) fn finish_period(&mut self, epoch: u64, result: Result<Comparison, String>) {
        if self.trends.epoch != epoch {
            return;
        }
        self.trends.loading = false;
        match result {
            Ok(data) => self.trends.comparison = Some(data),
            Err(e) => self.trends.period_error = Some(e),
        }
    }
    pub(crate) fn period_data(&self) -> (Option<i64>, usize, &[FolderChange]) {
        if self.trends.days == 0 {
            return (
                self.prev_snapshot_time,
                self.comparison_exclusions,
                &self.changes,
            );
        }
        match &self.trends.comparison {
            Some(d) => (d.baseline, d.excluded, &d.changes),
            None => (None, 0, &[]),
        }
    }
    pub(crate) fn period_label(&self) -> String {
        if let Some(time) = self.period_data().0 {
            format!(
                "两次扫描实际间隔 {}",
                span(self.trends.time.saturating_sub(time))
            )
        } else {
            "当前扫描无可比数据".into()
        }
    }
    pub(super) fn local_query(&mut self, text: &str, query: LocalQuery) {
        self.show_local_plan();
        self.insights.dialogue.error = None;
        self.insights.dialogue.scan = None;
        if let LocalQuery::Growth { days, software } = query {
            if self.tree.is_none() {
                self.insights.dialogue.error = Some("请先扫描一个磁盘或文件夹再比较。".into());
                return;
            }
            if let Some(letter) = space_ai::conversation::requested_drive(text)
                && !self.tree.as_ref().is_some_and(|tree| {
                    tree.is_drive_root
                        && tree
                            .root_path
                            .to_string_lossy()
                            .to_ascii_uppercase()
                            .starts_with(letter)
                })
            {
                self.insights.dialogue.error =
                    Some(format!("请先切换到 {letter}: 的整盘扫描再查询。"));
                return;
            }
            self.tab = MainTab::Changes;
            self.trends.software = software;
            self.change_period(days);
        } else {
            self.center(CleanupPage::History);
        }
        self.trends.query = Some(query);
        self.assistant.question.clear();
        self.insights.dialogue.revision += 1;
    }
}

pub(crate) fn span(seconds: i64) -> String {
    match seconds {
        ..=59 => format!("{} 秒", seconds.max(0)),
        60..=3599 => format!("{} 分钟", seconds / 60),
        3600..=86399 => format!("{} 小时", seconds / 3600),
        _ => format!("{} 天 {} 小时", seconds / 86400, seconds % 86400 / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incomplete_software_scope_does_not_poison_a_sibling() {
        use space_core::{model::NodeKind, scan::RawNode};
        let folder = |name: &str| RawNode {
            name: name.into(),
            kind: NodeKind::Dir,
            alloc: 0,
            apparent: 0,
            mtime: 1,
            ctime: 1,
            atime: 1,
            flags: 0,
            children: vec![],
        };
        let mut raw = folder("Local");
        for name in ["Docker", "Steam"] {
            let mut dir = folder(name);
            let mut file = folder("data");
            file.kind = NodeKind::File;
            file.alloc = 4096;
            dir.children.push(file);
            raw.children.push(dir);
        }
        let tree = Tree::from_scan(raw, r"D:\Users\A\AppData\Local".into());
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let inv = insights::Inventory::build(&tree, &vals);
        let row = sample(&tree, &vals, &inv, 10, true, &["DOCKER/data".into()]);
        assert!(!row.coverage.contains_key("Docker Desktop"));
        assert!(row.coverage.contains_key("Steam"));
        assert!(
            sample(&tree, &vals, &inv, 11, true, &[String::new()])
                .coverage
                .is_empty()
        );
    }
    #[test]
    fn routes_factual_trends_without_swallowing_explanations() {
        assert_eq!(
            LocalQuery::parse("近 30 天哪些软件增长最多？"),
            Some(LocalQuery::Growth {
                days: 30,
                software: true
            })
        );
        assert_eq!(
            LocalQuery::parse("上次清理后空间变化多少？"),
            Some(LocalQuery::Impact)
        );
        assert_eq!(LocalQuery::parse("为什么最近软件增长这么快？"), None);
    }
    #[test]
    fn software_period_uses_real_samples_and_skips_partial_scans() {
        let mut state = Trends::default();
        let rows = [
            (1, false),
            (11, false),
            (25, true),
            (27, false),
            (30, false),
        ]
        .into_iter()
        .map(|(day, partial)| Sample {
            time: day * 86400,
            partial,
            ..Default::default()
        })
        .collect();
        state.install(Arc::new(rows), None, 30 * 86400);
        assert_eq!(state.software_pair().unwrap().0.time, 27 * 86400);
        state.days = 7;
        assert_eq!(state.samples().len(), 3);
        assert_eq!(state.software_pair().unwrap().0.time, 27 * 86400);
        state.days = 30;
        assert_eq!(state.software_pair().unwrap().0.time, 86400);
        state.time = 25 * 86400;
        assert!(state.software_pair().is_none());
    }
}
