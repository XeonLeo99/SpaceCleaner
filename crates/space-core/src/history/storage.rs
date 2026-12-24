use super::{HistoryEntry, HistorySnapshot, history_dir, read_snapshot, root_key, write_snapshot};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const PACKED: &[u8; 6] = b"SCHIS3";
const MAX_PAYLOAD: u64 = 256 * 1024 * 1024;

// Retain a fixed-size prefix so a wrong timestamp or privilege can be
// rejected without inflating the snapshot. Gzip verifies integrity at EOF.
fn write_stored(w: &mut impl Write, root: &Path, snap: &HistorySnapshot) -> io::Result<()> {
    if snap.sizes.len() + snap.incomplete.len() < 64 {
        return write_snapshot(w, root, snap);
    }
    // Preserve the legacy uncompressed form above the bounded inflate limit.
    let bytes = 27
        + root.to_string_lossy().len() as u64
        + snap.sizes.keys().map(|s| 12 + s.len() as u64).sum::<u64>()
        + snap
            .incomplete
            .iter()
            .map(|s| 4 + s.len() as u64)
            .sum::<u64>();
    if bytes > MAX_PAYLOAD {
        return write_snapshot(w, root, snap);
    }
    w.write_all(PACKED)?;
    w.write_all(&snap.time.to_le_bytes())?;
    w.write_all(&[snap.elevated as u8])?;
    let mut encoder = GzEncoder::new(w, Compression::fast());
    let mut buffer = BufWriter::with_capacity(32768, &mut encoder);
    write_snapshot(&mut buffer, root, snap)?;
    buffer.flush()?;
    drop(buffer);
    encoder.finish()?;
    Ok(())
}

fn decode(
    header: [u8; 15],
    mut source: impl Read,
    root: Option<&Path>,
) -> io::Result<HistorySnapshot> {
    let mut data = Vec::new();
    if &header[..6] == PACKED {
        GzDecoder::new(source)
            .take(MAX_PAYLOAD + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > MAX_PAYLOAD || data.get(6..15) != Some(&header[6..]) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid packed snapshot",
            ));
        }
    } else {
        data.extend_from_slice(&header);
        source.read_to_end(&mut data)?;
    }
    read_snapshot(&data, root)
}

const RECENT: usize = 10;
const DAILY: i64 = 60;
const DAY: i64 = 86_400;

struct Stored {
    entry: HistoryEntry,
    sequence: u32,
    failed: bool,
}

// Original names are <root>-<seconds>.bin. A sequence breaks ties without
// changing the stored time. Mark failed scans so pruning needs no payloads.
fn entries(dir: &Path, root: &Path) -> io::Result<Vec<Stored>> {
    let files = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let prefix = format!("{}-", root_key(root));
    let mut list = Vec::new();
    for file in files {
        let file = file?;
        let name = file.file_name();
        let Some(stem) = name
            .to_str()
            .and_then(|s| s.strip_prefix(&prefix))
            .and_then(|s| s.strip_suffix(".bin"))
        else {
            continue;
        };
        let failed = stem.strip_suffix(".failed");
        let stem = failed.unwrap_or(stem);
        let (time, seq) = stem.split_once('.').unwrap_or((stem, "0"));
        let (Ok(time), Ok(sequence)) = (time.parse(), seq.parse()) else {
            continue;
        };
        if file.file_type()?.is_file() {
            list.push(Stored {
                entry: HistoryEntry {
                    file: file.path(),
                    time,
                },
                sequence,
                failed: failed.is_some(),
            });
        }
    }
    list.sort_unstable_by_key(|s| Reverse((s.entry.time, s.sequence)));
    Ok(list)
}

pub fn list_snapshots(root: &Path) -> Vec<HistoryEntry> {
    entries(&history_dir(), root)
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.entry)
        .collect()
}

pub fn load_snapshot(file: &Path) -> io::Result<HistorySnapshot> {
    let mut f = File::open(file)?;
    let mut header = [0; 15];
    f.read_exact(&mut header)?;
    decode(header, f, None)
}

pub fn save_snapshot(root: &Path, snap: &HistorySnapshot) -> io::Result<PathBuf> {
    save_in(&history_dir(), root, snap)
}

fn save_in(dir: &Path, root: &Path, snap: &HistorySnapshot) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let key = root_key(root);
    let last = entries(dir, root)?
        .into_iter()
        .find(|s| s.entry.time == snap.time);
    let start = last.map_or(0, |s| u64::from(s.sequence) + 1);
    let readable = snap.readable_root();
    for sequence in start..=u64::from(u32::MAX) {
        let mut stem = format!("{key}-{}", snap.time);
        if sequence != 0 {
            stem.push_str(&format!(".{sequence}"));
        }
        let tmp = dir.join(format!("{stem}.tmp"));
        let file = match File::create_new(&tmp) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            other => other?,
        };
        let good = dir.join(format!("{stem}.bin"));
        let failed = dir.join(format!("{stem}.failed.bin"));
        let path = if readable { &good } else { &failed };
        let result = (|| -> io::Result<bool> {
            // A concurrent writer may have published since we listed the directory.
            if good.try_exists()? || failed.try_exists()? {
                return Ok(false);
            }
            let mut out = BufWriter::new(file);
            write_stored(&mut out, root, snap)?;
            out.flush()?;
            drop(out);
            fs::rename(&tmp, path)?;
            Ok(true)
        })();
        if !matches!(result, Ok(true)) {
            let _ = fs::remove_file(tmp);
            result?;
            continue;
        }
        prune(dir, root)?;
        return Ok(path.clone());
    }
    Err(io::Error::other("too many snapshots in one second"))
}

fn prune(dir: &Path, root: &Path) -> io::Result<()> {
    let list = entries(dir, root)?;
    let Some(newest) = list.first() else {
        return Ok(());
    };
    // UTC days relative to the latest scan, independent of wall clock or DST.
    // Recent scans count as daily representatives too. At most RECENT + DAILY.
    let first_day = newest.entry.time.div_euclid(DAY) - DAILY + 1;
    let mut days = HashSet::new();
    for (index, stored) in list.into_iter().enumerate() {
        let day = stored.entry.time.div_euclid(DAY);
        let representative = !stored.failed && day >= first_day && days.insert(day);
        if index >= RECENT && !representative {
            let _ = fs::remove_file(stored.entry.file);
        }
    }
    Ok(())
}

/// With `days == 0`, return the most recent comparable scan before `now`.
/// Otherwise return the earliest comparable scan in `[now - days * 86400, now)`.
/// Times are Unix seconds. Use the returned `time` for the actual elapsed span;
/// a sparse history may cover less than the requested period.
pub fn period_baseline(
    root: &Path,
    elevated: bool,
    now: i64,
    days: u32,
) -> io::Result<Option<HistorySnapshot>> {
    baseline_in(&history_dir(), root, elevated, now, days)
}

fn baseline_in(
    dir: &Path,
    root: &Path,
    elevated: bool,
    now: i64,
    days: u32,
) -> io::Result<Option<HistorySnapshot>> {
    let mut list = entries(dir, root)?;
    let start = if days == 0 {
        i64::MIN
    } else {
        list.reverse();
        now.saturating_sub(i64::from(days) * DAY)
    };
    for stored in list {
        let entry = stored.entry;
        if stored.failed || !(start..now).contains(&entry.time) {
            continue;
        }
        // A corrupt or concurrently pruned file must not hide a valid baseline.
        if let Ok(file) = File::open(&entry.file)
            && let Ok(Some(snapshot)) = read_candidate(file, root, entry.time, elevated)
        {
            return Ok(Some(snapshot));
        }
    }
    Ok(None)
}

fn read_candidate(
    mut file: impl Read,
    root: &Path,
    time: i64,
    elevated: bool,
) -> io::Result<Option<HistorySnapshot>> {
    // Both formats begin with magic, seconds and elevation. Check these
    // before allocating or reading a potentially large directory map.
    let mut header = [0; 15];
    file.read_exact(&mut header)?;
    if (&header[..6] != super::MAGIC
        && &header[..6] != super::LEGACY_MAGIC
        && &header[..6] != PACKED)
        || header[6..14] != time.to_le_bytes()
        || header[14] != u8::from(elevated)
    {
        return Ok(None);
    }
    let snapshot = decode(header, file, Some(root))?;
    Ok(snapshot.readable_root().then_some(snapshot))
}

#[cfg(test)]
mod tests;
