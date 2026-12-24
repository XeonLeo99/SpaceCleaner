//! Lifetime measurements, independent of the rolling list of detailed reports.
use super::{CleanupBatchReport, DriveInfo, SpaceCleanerApp, read_private, write_private};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FILE: &str = "impact.dat";
const HISTORY_LIMIT: usize = 20;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Impact {
    pub(crate) batches: u64,
    pub(crate) measured: u64,
    pub(crate) drives: BTreeMap<char, DriveImpact>,
    pub(crate) last: Option<LastBatch>,
    recent: Vec<u64>,
    #[serde(skip)]
    pub(crate) unreadable: bool,
    #[serde(skip)]
    pub(crate) unsaved: bool,
    #[serde(skip)]
    pub(crate) expanded_batch: Option<usize>,
    #[serde(skip)]
    pub(crate) editing_alert: Option<(char, bool)>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LastBatch {
    pub(crate) time: i64,
    pub(crate) ok: usize,
    pub(crate) items: usize,
    pub(crate) net: Option<i128>,
    letters: Vec<char>,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct DriveImpact {
    pub(crate) net: i128,
    pub(crate) time: i64,
    pub(crate) last_delta: i64,
    baseline: Option<Baseline>,
}

#[derive(Serialize, Deserialize)]
struct Baseline {
    total: u64,
    avail: u64,
    volume: u64,
}

// A stable, bounded replay key. Reports have second-resolution timestamps and
// no batch ID; keep neither the original paths nor the serialized reports.
fn fingerprint(value: &impl Serialize) -> u64 {
    serde_json::to_vec(value)
        .expect("plain report fields are JSON serializable")
        .into_iter()
        .fold(0xcbf29ce484222325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        })
}

fn sample(letter: char, drives: &[DriveInfo]) -> Option<Baseline> {
    let d = drives
        .iter()
        .find(|d| d.letter.eq_ignore_ascii_case(&letter))?;
    (d.total > 0 && d.avail <= d.total && !d.fs_name.is_empty()).then(|| Baseline {
        total: d.total,
        avail: d.avail,
        volume: fingerprint(&(&d.fs_name, &d.label)),
    })
}

impl DriveImpact {
    pub(crate) fn since(&self, letter: char, drives: &[DriveInfo]) -> Option<i128> {
        let before = self.baseline.as_ref()?;
        let now = sample(letter, drives)?;
        (before.total == now.total && before.volume == now.volume)
            .then(|| i128::from(now.avail) - i128::from(before.avail))
    }
}

impl SpaceCleanerApp {
    pub(crate) fn recycled_bytes(report: &CleanupBatchReport) -> Option<u64> {
        use space_ai::cleaner::CleanupActionKind::{RecycleBin, RecycleContents};
        report
            .outcomes
            .iter()
            .filter(|o| o.ok && matches!(o.action, RecycleBin | RecycleContents))
            .map(|o| o.estimated_bytes)
            .reduce(u64::saturating_add)
    }

    // total_freed_bytes clips negative results to zero. Retain the sign of
    // every measured volume, including space consumed on the backup drive.
    pub(crate) fn measured_net(report: &CleanupBatchReport) -> Option<i128> {
        (!report.drive_deltas.is_empty()).then(|| {
            report
                .drive_deltas
                .iter()
                .map(|&(_, delta)| i128::from(delta))
                .sum()
        })
    }
}

impl Impact {
    pub(crate) fn load(history: &[CleanupBatchReport]) -> Self {
        let mut data = match read_private::<Self>(FILE) {
            Ok(data) => data,
            Err(e) => Self {
                unreadable: !e
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                ..Self::default()
            },
        };
        if data.merge_history(history) && !data.unreadable {
            data.unsaved = write_private(FILE, &data).is_err();
        }
        data
    }

    // cleanup.dat is newest first. Replay only the missing prefix, including
    // after a crash between the two writes. Old reports have no post-sample.
    fn merge_history(&mut self, history: &[CleanupBatchReport]) -> bool {
        let missing: Vec<_> = history
            .iter()
            .take(HISTORY_LIMIT)
            .take_while(|r| self.last.as_ref().is_none_or(|last| r.time >= last.time))
            .map(|r| (r, fingerprint(r)))
            .take_while(|(_, id)| !self.recent.contains(id))
            .collect();
        let changed = !missing.is_empty();
        for (report, id) in missing.into_iter().rev() {
            self.add(report, &[], id);
        }
        changed
    }

    pub(crate) fn record(
        &mut self,
        report: &CleanupBatchReport,
        drives: &[DriveInfo],
    ) -> anyhow::Result<()> {
        self.add(report, drives, fingerprint(report));
        anyhow::ensure!(!self.unreadable, "无法读取原有清理汇总，已保留原文件");
        let saved = write_private(FILE, self);
        self.unsaved = saved.is_err();
        saved
    }

    fn add(&mut self, report: &CleanupBatchReport, drives: &[DriveInfo], id: u64) {
        if self.recent.contains(&id) {
            return;
        }
        self.recent.insert(0, id);
        self.recent.truncate(HISTORY_LIMIT * 2);
        self.expanded_batch = None;
        self.batches += 1;
        let net = SpaceCleanerApp::measured_net(report);
        self.measured += u64::from(net.is_some());
        let mut letters = vec![];
        for &(letter, delta) in &report.drive_deltas {
            let letter = letter.to_ascii_uppercase();
            let drive = self.drives.entry(letter).or_default();
            drive.net += i128::from(delta);
            drive.time = report.time;
            drive.last_delta = delta;
            drive.baseline = sample(letter, drives);
            letters.push(letter);
        }
        self.last = Some(LastBatch {
            time: report.time,
            ok: report.outcomes.iter().filter(|o| o.ok).count(),
            items: report.outcomes.len(),
            net,
            letters,
        });
    }

    pub(crate) fn net(&self) -> Option<i128> {
        (self.measured > 0).then(|| self.drives.values().map(|d| d.net).sum())
    }

    // Do not silently present a partial sum when a volume is now offline.
    pub(crate) fn since_last(&self, drives: &[DriveInfo]) -> Option<i128> {
        let last = self.last.as_ref()?;
        last.net?;
        last.letters
            .iter()
            .map(|&l| self.drives.get(&l)?.since(l, drives))
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_ai::cleaner::{CleanupActionKind, CleanupItemOutcome};

    fn report(time: i64, deltas: &[(char, i64)]) -> CleanupBatchReport {
        CleanupBatchReport {
            time,
            drive_deltas: deltas.to_vec(),
            outcomes: vec![CleanupItemOutcome {
                action: CleanupActionKind::RecycleBin,
                estimated_bytes: u64::MAX,
                path: r"C:\private\item.txt".into(),
                title: "item.txt".into(),
                ok: true,
                message: String::new(),
                freed_bytes: 0,
            }],
            total_freed_bytes: 0,
            backup_id: None,
            running_blockers: Vec::new(),
        }
    }

    fn drive(letter: char, avail: u64) -> DriveInfo {
        DriveInfo {
            letter,
            root: format!("{letter}:\\").into(),
            label: "Data".into(),
            fs_name: "NTFS".into(),
            total: 1000,
            used: 1000 - avail,
            avail,
        }
    }

    #[test]
    fn recycled_size_is_independent_of_volume_noise_and_failed_items() {
        let mut r = report(30, &[('C', -4096)]);
        r.outcomes[0].estimated_bytes = 60_000_000;
        let mut failed = r.outcomes[0].clone();
        failed.ok = false;
        r.outcomes.push(failed);
        let mut cleared = r.outcomes[0].clone();
        cleared.action = CleanupActionKind::PurgeBuildCache;
        r.outcomes.push(cleared);
        assert_eq!(SpaceCleanerApp::recycled_bytes(&r), Some(60_000_000));
        assert_eq!(SpaceCleanerApp::measured_net(&r), Some(-4096));
        r.outcomes[0].ok = false;
        assert_eq!(SpaceCleanerApp::recycled_bytes(&r), None);
    }

    #[test]
    fn migration_is_idempotent_and_survives_rolling_history() {
        let history: Vec<_> = (1..=20).rev().map(|i| report(i, &[('C', 10)])).collect();
        let mut data = Impact::default();
        assert!(data.merge_history(&history));
        assert_eq!(data.net(), Some(200));
        assert_eq!(data.last.as_ref().unwrap().time, 20);
        assert_eq!(data.since_last(&[drive('C', 450)]), None);
        let json = serde_json::to_string(&data).unwrap();
        assert!(!json.contains("private") && !json.contains("item.txt"));
        let mut loaded: Impact = serde_json::from_str(&json).unwrap();
        assert!(!loaded.merge_history(&history));
        for time in 21..=65 {
            let r = report(time, &[('C', -1)]);
            loaded.add(&r, &[drive('C', 450)], fingerprint(&r));
        }
        assert!(!loaded.merge_history(&history));
        assert_eq!(loaded.batches, 65);
        assert_eq!(loaded.net(), Some(155));
        // If only cleanup.dat was written, recover the new measurement once.
        let new = report(66, &[('C', 1)]);
        assert!(loaded.merge_history(&[new.clone(), new, report(65, &[('C', -1)])]));
        assert_eq!(loaded.net(), Some(156));
        assert_eq!(loaded.since_last(&[drive('C', 475)]), None);
    }

    #[test]
    fn distinct_jobs_in_one_second_and_negative_cross_drive_results_count() {
        let first = report(1, &[('c', 50), ('D', -80)]);
        let mut next = first.clone();
        next.outcomes[0].path = r"C:\other.txt".into();
        let mut data = Impact::default();
        data.merge_history(&[next, first.clone(), first]);
        assert_eq!(data.batches, 2);
        assert_eq!(data.net(), Some(-60));
        assert_eq!(data.drives[&'C'].net, 100);
        assert_eq!(data.drives[&'D'].net, -160);
        let extreme = report(2, &[('C', i64::MIN), ('D', i64::MIN)]);
        assert_eq!(
            SpaceCleanerApp::measured_net(&extreme),
            Some(-(1_i128 << 64))
        );
        let missing = report(3, &[]);
        data.merge_history(&[missing]);
        assert_eq!(data.measured, 2);
        assert_eq!(data.last.unwrap().net, None);
    }

    #[test]
    fn since_last_requires_matching_post_samples_for_every_measured_volume() {
        let r = report(1, &[('C', 150), ('D', -20)]);
        let mut data = Impact::default();
        data.add(&r, &[drive('C', 400), drive('D', 250)], fingerprint(&r));
        let saved = serde_json::to_string(&data).unwrap();
        let loaded: Impact = serde_json::from_str(&saved).unwrap();
        let mut now = [drive('C', 320), drive('D', 275), drive('E', 999)];
        assert_eq!(loaded.since_last(&now), Some(-55));
        assert_eq!(loaded.since_last(&now[..1]), None);
        assert_eq!(loaded.drives[&'C'].since('C', &now), Some(-80));
        now[1].total = 2000;
        assert_eq!(loaded.since_last(&now), None);
        now[1].total = 1000;
        now[1].label = "Another volume".into();
        assert_eq!(loaded.since_last(&now), None);
        let next = report(2, &[('C', 0)]);
        data.add(&next, &[], fingerprint(&next));
        assert_eq!(data.since_last(&now), None);
        assert_eq!(data.last.unwrap().net, Some(0));
    }
}
