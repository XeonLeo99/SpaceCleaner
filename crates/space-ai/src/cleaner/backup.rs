use super::{
    CleanupJobItem, CleanupProgress, check_subtree, copy_dir_recursive, file_identity,
    inspect_target, reject_link, sanitize_backup_name, validate_cleanup_target, volume_root_of,
};
use crate::rules::check_hard_redline;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use space_core::model::{list_windows_drives, now_unix_secs};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

pub(super) const BACKUP_DIR_NAME: &str = "SpaceCleanerBackups";
const OBSERVE_DAYS: u32 = 7;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupItem {
    pub original_path: String,
    pub backup_path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupManifest {
    pub id: String,
    pub created_secs: i64,
    pub observe_days: u32,
    pub backup_dir: String,
    pub total_bytes: u64,
    pub items: Vec<BackupItem>,
}

pub fn find_backup_root(avoid_drive: Option<char>, min_bytes: u64) -> Option<PathBuf> {
    backup_destination(&list_windows_drives(), avoid_drive, min_bytes)
}

pub(super) fn backup_destination(
    drives: &[space_core::model::DriveInfo],
    avoid_drive: Option<char>,
    min_bytes: u64,
) -> Option<PathBuf> {
    let best = drives
        .iter()
        .filter(|d| {
            Some(d.letter.to_ascii_uppercase()) != avoid_drive.map(|c| c.to_ascii_uppercase())
        })
        .filter(|d| d.avail >= min_bytes)
        .max_by_key(|d| d.avail)?;
    Some(best.root.join(BACKUP_DIR_NAME))
}

pub(super) fn execute_backup_clean(
    item: &CleanupJobItem,
    progress: &CleanupProgress,
    backup_manifest: &mut Option<BackupManifest>,
) -> Result<String> {
    let valid = validate_cleanup_target(&item.path)?;
    check_subtree(&valid)?;
    let source =
        volume_root_of(&valid).ok_or_else(|| anyhow::anyhow!("无法确认当前盘符，已跳过"))?;
    let drive_char = source.to_string_lossy().chars().next();
    let need = item.estimated_bytes.saturating_add(512 * 1024 * 1024);
    let manifest = match backup_manifest.as_mut() {
        Some(m) => m,
        None => {
            let root = find_backup_root(drive_char, need)
                .ok_or_else(|| anyhow::anyhow!("其他盘没有足够的空间存放副本，已保留原文件"))?;
            let id = format!(
                "backup_{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            );
            let dir = root.join(&id);
            fs::create_dir_all(&dir)?;
            *backup_manifest = Some(BackupManifest {
                id,
                created_secs: now_unix_secs(),
                observe_days: OBSERVE_DAYS,
                backup_dir: dir.to_string_lossy().into_owned(),
                total_bytes: 0,
                items: Vec::new(),
            });
            backup_manifest.as_mut().unwrap()
        }
    };
    if volume_root_of(Path::new(&manifest.backup_dir)) == Some(source)
        || file_identity(Path::new(&manifest.backup_dir))?.volume
            == item.expected_identity()?.volume
    {
        bail!("副本和原文件在同一盘，已跳过")
    }
    let b_item = backup_single_path(
        &valid,
        &Path::new(&manifest.backup_dir).join(manifest.items.len().to_string()),
    )?;
    manifest.total_bytes = manifest.total_bytes.saturating_add(b_item.size_bytes);
    manifest.items.push(b_item);
    write_manifest(manifest)?;

    // Clean contents while preserving directory shell (skipping locked files).
    if progress.cancel.load(Relaxed) {
        bail!("已备份，按要求停止清理");
    }
    item.recheck()?;
    let saved = manifest.items.last().unwrap();
    let skipped = clean_verified(&valid, Path::new(&saved.backup_path), progress)?;
    if skipped > 0 {
        bail!("已备份，部分完成（跳过 {skipped} 个占用项目）")
    } else {
        Ok(format!(
            "已转存到 {}，可从「清理记录 → 跨盘转存记录」还原",
            manifest.backup_dir
        ))
    }
}

pub(super) fn backup_single_path(src: &Path, backup_dir: &Path) -> Result<BackupItem> {
    let safe = sanitize_backup_name(src);
    let dst = backup_dir.join(safe);
    let meta = fs::symlink_metadata(src)?;
    reject_link(&meta)?;
    let is_dir = meta.is_dir();
    let size_bytes = if is_dir {
        copy_dir_recursive(src, &dst)?
    } else {
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p)?;
        }
        fs::copy(src, &dst)?
    };
    Ok(BackupItem {
        original_path: src.to_string_lossy().into_owned(),
        backup_path: dst.to_string_lossy().into_owned(),
        is_dir,
        size_bytes,
    })
}

pub fn same_file_contents(a: &Path, b: &Path) -> Result<bool> {
    use std::io::Read;
    let mut left = fs::File::open(a)?;
    let mut right = fs::File::open(b)?;
    if left.metadata()?.len() != right.metadata()?.len() {
        return Ok(false);
    }
    let mut buf = vec![0u8; 128 * 1024];
    let mut other = vec![0u8; buf.len()];
    loop {
        let n = left.read(&mut buf)?;
        if n == 0 {
            return Ok(right.read(&mut other)? == 0);
        }
        right.read_exact(&mut other[..n])?;
        if buf[..n] != other[..n] {
            return Ok(false);
        }
    }
}

// Walk the saved copy, not the live tree. Never recursively delete a live directory.
pub(super) fn clean_verified(
    live: &Path,
    saved: &Path,
    progress: &CleanupProgress,
) -> Result<usize> {
    if progress.cancel.load(Relaxed) {
        bail!("已停止，未处理的文件保留原位");
    }
    validate_cleanup_target(live)?;
    let saved_meta = fs::symlink_metadata(saved)?;
    reject_link(&saved_meta)?;
    let (live_id, live_meta) = inspect_target(live)?;
    if live_meta.is_dir() != saved_meta.is_dir() {
        return Ok(1);
    }
    if saved_meta.is_file() {
        // Reject hard links to the original and swaps during a long comparison.
        let saved_id = file_identity(saved)?;
        if live_id == saved_id
            || !same_file_contents(live, saved)?
            || file_identity(saved)? != saved_id
            || file_identity(live)? != live_id
            || progress.cancel.load(Relaxed)
        {
            return Ok(1);
        }
        fs::remove_file(live)?;
        return Ok(0);
    }
    let mut skipped = 0;
    for entry in fs::read_dir(saved)? {
        let e = entry?;
        let file = live.join(e.file_name());
        if progress.cancel.load(Relaxed) {
            bail!("已停止，未处理的文件保留原位");
        }
        match clean_verified(&file, &e.path(), progress) {
            Ok(0) if e.file_type()?.is_dir() => {
                if fs::remove_dir(&file).is_err() {
                    skipped += 1;
                }
            }
            Ok(n) => skipped += n,
            Err(_) => skipped += 1,
        }
    }
    if skipped == 0 && fs::read_dir(live)?.next().is_some() {
        skipped = 1;
    }
    Ok(skipped)
}

pub(super) fn write_manifest(m: &BackupManifest) -> Result<()> {
    let path = Path::new(&m.backup_dir).join("manifest.json");
    let data = serde_json::to_string_pretty(m)?;
    let tmp = path.with_extension("tmp");
    let mut f = fs::File::create(&tmp)?;
    std::io::Write::write_all(&mut f, data.as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, path)?;
    Ok(())
}

pub fn list_backups() -> Vec<BackupManifest> {
    let mut out = Vec::new();
    for drv in list_windows_drives() {
        let root = drv.root.join(BACKUP_DIR_NAME);
        let Ok(rd) = fs::read_dir(root) else { continue };
        for ent in rd.flatten() {
            let mf = ent.path().join("manifest.json");
            if let Ok(raw) = fs::read_to_string(mf) {
                if let Ok(parsed) = serde_json::from_str::<BackupManifest>(&raw)
                    && Path::new(&parsed.backup_dir) == ent.path()
                    && parsed.id.starts_with("backup_")
                    && ent.file_name() == std::ffi::OsStr::new(&parsed.id)
                    && parsed.items.iter().all(|i| {
                        Path::new(&i.backup_path).starts_with(ent.path())
                            && !Path::new(&i.backup_path)
                                .components()
                                .any(|c| c == std::path::Component::ParentDir)
                            && check_hard_redline(Path::new(&i.original_path)).is_none()
                    })
                {
                    out.push(parsed);
                }
            }
        }
    }
    out.sort_by_key(|m| std::cmp::Reverse(m.created_secs));
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Conflict {
    #[default]
    KeepBoth,
    Skip,
    Replace,
}

fn restore_entry(
    src: &Path,
    dst: &Path,
    conflict: Conflict,
    progress: &CleanupProgress,
) -> Result<usize> {
    if progress.cancel.load(Relaxed) {
        bail!("已停止恢复，备份仍保留");
    }
    if check_hard_redline(dst).is_some() || !dst.is_absolute() || dst.parent().is_none() {
        bail!("无效恢复路径");
    }
    if let Some(existing) = dst.ancestors().find(|p| p.exists())
        && existing.parent().is_some()
    {
        validate_cleanup_target(existing)?;
    }
    if fs::symlink_metadata(src)?.is_symlink() {
        bail!("备份中含有链接");
    }
    if src.is_dir() {
        fs::create_dir_all(dst)?;
        let mut count = 0;
        for e in fs::read_dir(src)? {
            let e = e?;
            count += restore_entry(&e.path(), &dst.join(e.file_name()), conflict, progress)?;
        }
        return Ok(count);
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut target = dst.to_path_buf();
    if dst.exists() {
        match conflict {
            Conflict::Skip => return Ok(0),
            Conflict::Replace => {}
            Conflict::KeepBoth => {
                let name = dst.file_name().unwrap().to_string_lossy();
                for i in 1.. {
                    target = dst.with_file_name(format!("恢复-{i}-{name}"));
                    if !target.exists() {
                        break;
                    }
                }
            }
        }
    }
    if conflict == Conflict::Replace {
        fs::copy(src, &target)?;
    } else {
        let mut file = fs::File::create_new(&target)?;
        std::io::copy(&mut fs::File::open(src)?, &mut file)?;
    }
    Ok(1)
}

pub fn restore_backup(
    manifest: &BackupManifest,
    conflict: Conflict,
    progress: &CleanupProgress,
) -> Result<usize> {
    let mut restored = 0usize;
    for item in &manifest.items {
        let src = Path::new(&item.backup_path);
        let dst = Path::new(&item.original_path);
        if !src
            .canonicalize()?
            .starts_with(Path::new(&manifest.backup_dir).canonicalize()?)
        {
            bail!("备份路径不匹配");
        }
        restored += restore_entry(src, dst, conflict, progress)?;
    }
    Ok(restored)
}

pub fn delete_backup(manifest: &BackupManifest) -> Result<()> {
    let dir = Path::new(&manifest.backup_dir);
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}
