//! Local scan aggregates. Only completed scans call `record`; restoring a
//! cached tree uses `load` and must not advance the timeline.

use crate::store::{read_private, write_private};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use space_core::elevation::app_data_dir;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Path;

const DATA: &str = "timeline.dat";
const LOCK: &str = "timeline.lock";
const DAY: i64 = 86_400;
const DAYS: i64 = 90;
const RECENT: usize = 32;
const MAX_SERIES: usize = 16;
const MAX_SOFTWARE: usize = 128;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    /// Scan completion time, in Unix seconds.
    pub time: i64,
    pub used: u64,
    pub avail: Option<u64>,
    pub total: Option<u64>,
    /// A finished scan with gaps in coverage is displayable but not comparable.
    pub partial: bool,
    /// Full totals by software label, never node names, file lists or a top-N.
    pub software: BTreeMap<String, u64>,
    /// Fingerprints of the complete root sets only. A partial scan may compare
    /// an app only if both scans independently verified exactly the same roots.
    #[serde(default)]
    pub coverage: BTreeMap<String, u64>,
}

impl Sample {
    fn validate(&self) -> Result<()> {
        // Reject rather than truncate: a missing label would imply zero bytes.
        ensure!(self.software.len() <= MAX_SOFTWARE, "软件汇总超出上限");
        ensure!(
            self.coverage
                .keys()
                .all(|key| self.software.contains_key(key)),
            "软件覆盖范围无效"
        );
        for label in self.software.keys() {
            ensure!(
                !label.trim().is_empty() && label.len() <= 128 && !label.contains(['/', '\\']),
                "无效的软件名称"
            );
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
enum Archive {
    V1(Vec<Series>),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Series {
    root: String,
    elevated: bool,
    samples: Vec<Sample>,
}

fn root_key(root: &Path) -> Result<String> {
    let absolute = std::path::absolute(root)?;
    let path = absolute.to_str().context("扫描根路径编码无效")?;
    #[cfg(windows)]
    let path = path
        .trim_end_matches(['/', '\\'])
        .replace('/', "\\")
        .to_lowercase();
    Ok(path.to_owned())
}

fn read_archive() -> Result<Vec<Series>> {
    let Archive::V1(series) = match read_private(DATA) {
        Ok(data) => data,
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == ErrorKind::NotFound) =>
        {
            return Ok(Vec::new());
        }
        Err(e) => return Err(e.context("无法读取扫描历史")),
    };
    ensure!(series.len() <= MAX_SERIES, "扫描历史分组过多");
    let mut seen = BTreeSet::new();
    for group in &series {
        ensure!(
            !group.root.is_empty() && seen.insert((&group.root, group.elevated)),
            "扫描历史分组无效"
        );
        let samples = &group.samples;
        ensure!(
            !samples.is_empty()
                && samples.len() <= RECENT + DAYS as usize + 1
                && samples.windows(2).all(|w| w[0].time < w[1].time),
            "扫描历史序列无效"
        );
        for sample in samples {
            sample.validate()?;
        }
    }
    Ok(series)
}

/// Read the matching series in chronological order, without creating any files.
pub fn load(root: &Path, elevated: bool) -> Result<Vec<Sample>> {
    let key = root_key(root)?;
    let _guard = match File::open(app_data_dir().join(LOCK)) {
        Ok(file) => {
            file.lock_shared()?;
            Some(file)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    Ok(read_archive()?
        .into_iter()
        .find(|s| s.root == key && s.elevated == elevated)
        .map(|s| s.samples)
        .unwrap_or_default())
}

/// Keep a continuous tail even during frequent rescans, plus the last reliable
/// observation (or last partial one) per older UTC day. Anchor to scan time so
/// delayed background jobs cannot move the retention window backwards.
fn insert(samples: &mut Vec<Sample>, sample: Sample) -> bool {
    match samples.binary_search_by_key(&sample.time, |s| s.time) {
        Ok(i) if samples[i].partial && !sample.partial => samples[i] = sample,
        Ok(_) => return false,
        Err(i) => samples.insert(i, sample),
    }
    let cutoff = samples.last().unwrap().time.saturating_sub(DAYS * DAY);
    samples.retain(|s| s.time >= cutoff);
    if samples.len() > RECENT {
        let recent = samples.split_off(samples.len() - RECENT);
        let mut daily = BTreeMap::<i64, Sample>::new();
        for s in samples.drain(..) {
            let day = s.time.div_euclid(DAY);
            if !s.partial || daily.get(&day).is_none_or(|prev| prev.partial) {
                daily.insert(day, s);
            }
        }
        samples.extend(daily.into_values());
        samples.extend(recent);
    }
    true
}

/// Add a completed scan and return its series in chronological order.
pub fn record(root: &Path, elevated: bool, sample: Sample) -> Result<Vec<Sample>> {
    sample.validate()?;
    let key = root_key(root)?;
    let dir = app_data_dir();
    fs::create_dir_all(&dir)?;
    // The store atomically replaces DATA, so lock a stable sibling across the
    // entire read-modify-write, including other app instances and UAC relaunches.
    let guard = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK))?;
    guard.lock()?;
    let mut series = read_archive()?;
    let mut group = match series
        .iter()
        .position(|s| s.root == key && s.elevated == elevated)
    {
        Some(i) => series.remove(i),
        None => Series {
            root: key,
            elevated,
            samples: Vec::new(),
        },
    };
    if !insert(&mut group.samples, sample) {
        return Ok(group.samples);
    }
    // Bound the entire archive, not only each individual root. Cache reads do
    // not change eviction order.
    if series.len() == MAX_SERIES {
        series.remove(0);
    }
    series.push(group);
    let data = Archive::V1(series);
    write_private(DATA, &data).context("无法保存扫描历史")?;
    let Archive::V1(mut series) = data;
    Ok(series.pop().unwrap().samples)
}

/// Signed byte changes between comparable inventories, largest magnitude
/// first. Callers supply both samples from the same root and privilege level.
pub fn software_changes(before: &Sample, now: &Sample) -> Vec<(String, i64)> {
    if now.time <= before.time || before.total != now.total {
        return Vec::new();
    }
    let names: BTreeSet<_> = before.software.keys().chain(now.software.keys()).collect();
    let mut changes = Vec::new();
    for name in names {
        if (before.partial || now.partial) && !same_coverage(before, now, name) {
            continue;
        }
        let old = before.software.get(name).copied().unwrap_or(0);
        let new = now.software.get(name).copied().unwrap_or(0);
        let delta = i128::from(new) - i128::from(old);
        if delta != 0 {
            changes.push((
                name.clone(),
                delta.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
            ));
        }
    }
    changes.sort_by_key(|(_, delta)| std::cmp::Reverse(delta.unsigned_abs()));
    changes
}

fn same_coverage(a: &Sample, b: &Sample, name: &str) -> bool {
    a.coverage
        .get(name)
        .is_some_and(|v| Some(v) == b.coverage.get(name))
}

pub fn comparable(a: &Sample, b: &Sample) -> bool {
    a.time < b.time
        && a.total == b.total
        && ((!a.partial && !b.partial) || a.coverage.keys().any(|name| same_coverage(a, b, name)))
}

#[cfg(test)]
mod tests;
