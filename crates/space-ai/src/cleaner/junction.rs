use super::{
    CleanupJobItem, CleanupProgress, check_subtree, copy_dir_recursive, reject_link,
    sanitize_backup_name, validate_cleanup_target, volume_root_of,
};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use space_core::model::{list_windows_drives, now_unix_secs, query_fs_space};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

const MOVED_DIR_NAME: &str = "SpaceCleanerMoved";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JunctionManifest {
    pub id: String,
    pub created_secs: i64,
    pub original_path: String,
    pub target_path: String,
    pub move_dir: String,
    pub size_bytes: u64,
}

pub fn find_ntfs_destination(avoid_drive: Option<char>, min_bytes: u64) -> Option<PathBuf> {
    ntfs_destination(&list_windows_drives(), avoid_drive, min_bytes)
}

fn ntfs_destination(
    drives: &[space_core::model::DriveInfo],
    avoid_drive: Option<char>,
    min_bytes: u64,
) -> Option<PathBuf> {
    let best = drives
        .iter()
        .filter(|d| {
            Some(d.letter.to_ascii_uppercase()) != avoid_drive.map(|c| c.to_ascii_uppercase())
                && d.fs_name.eq_ignore_ascii_case("NTFS")
                && d.avail >= min_bytes
        })
        .max_by_key(|d| d.avail)?;
    Some(best.root.join(MOVED_DIR_NAME))
}

#[cfg(windows)]
fn is_ntfs_drive(drive_letter: char) -> bool {
    list_windows_drives().iter().any(|d| {
        d.letter.eq_ignore_ascii_case(&drive_letter) && d.fs_name.eq_ignore_ascii_case("NTFS")
    })
}

#[cfg(not(windows))]
fn is_ntfs_drive(_drive_letter: char) -> bool {
    false
}

pub(super) fn execute_move_junction(
    item: &CleanupJobItem,
    progress: &CleanupProgress,
) -> Result<String> {
    let valid = validate_cleanup_target(&item.path)?;
    if let Err(reason) = crate::rules::check_junction_eligible(&valid) {
        bail!("{reason}");
    }
    check_subtree(&valid)?;
    let source =
        volume_root_of(&valid).ok_or_else(|| anyhow::anyhow!("无法确认当前盘符，已跳过"))?;
    let drive_char = source
        .to_string_lossy()
        .chars()
        .next()
        .ok_or_else(|| anyhow::anyhow!("无效盘符"))?;
    if !is_ntfs_drive(drive_char) {
        bail!("仅支持从 NTFS 磁盘迁移并建立软链接");
    }
    let need = item.estimated_bytes.saturating_add(512 * 1024 * 1024);
    let moved_root = find_ntfs_destination(Some(drive_char), need)
        .ok_or_else(|| anyhow::anyhow!("未找到剩余空间足够的另一块 NTFS 磁盘"))?;
    let jm = move_dir_with_junction(&valid, &moved_root, progress)?;
    Ok(format!(
        "已迁移至 {} 并建软链接，后续新缓存将自动写入目标盘",
        jm.target_path
    ))
}

#[cfg(windows)]
fn create_ntfs_junction(link: &Path, target: &Path) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::GENERIC_WRITE;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            hDevice: *mut std::ffi::c_void,
            dwIoControlCode: u32,
            lpInBuffer: *const std::ffi::c_void,
            nInBufferSize: u32,
            lpOutBuffer: *mut std::ffi::c_void,
            nOutBufferSize: u32,
            lpBytesReturned: *mut u32,
            lpOverlapped: *mut std::ffi::c_void,
        ) -> i32;
    }

    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

    let canon = fs::canonicalize(target)?;
    let clean = canon
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_owned();
    let substitute = format!(r"\??\{clean}");
    let sub_w: Vec<u16> = substitute.encode_utf16().collect();
    let print_w: Vec<u16> = clean.encode_utf16().collect();
    let sub_bytes = u16::try_from(sub_w.len() * 2)?;
    let print_bytes = u16::try_from(print_w.len() * 2)?;
    let print_offset = sub_bytes
        .checked_add(2)
        .ok_or_else(|| anyhow::anyhow!("路径过长"))?;
    let path_buf_bytes = print_offset
        .checked_add(print_bytes)
        .and_then(|v| v.checked_add(2))
        .ok_or_else(|| anyhow::anyhow!("路径过长"))?;
    let reparse_data_len = 8u16
        .checked_add(path_buf_bytes)
        .ok_or_else(|| anyhow::anyhow!("路径过长"))?;

    let mut buf = Vec::with_capacity(8 + reparse_data_len as usize);
    buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf.extend_from_slice(&reparse_data_len.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&sub_bytes.to_le_bytes());
    buf.extend_from_slice(&print_offset.to_le_bytes());
    buf.extend_from_slice(&print_bytes.to_le_bytes());
    for u in sub_w {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    for u in print_w {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());

    fs::create_dir(link)?;
    let open_res = fs::File::options()
        .access_mode(GENERIC_WRITE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(link);
    let file = match open_res {
        Ok(f) => f,
        Err(e) => {
            let _ = fs::remove_dir(link);
            return Err(e.into());
        }
    };
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            buf.as_ptr().cast(),
            buf.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    drop(file);
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        let _ = fs::remove_dir(link);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn create_ntfs_junction(_link: &Path, _target: &Path) -> Result<()> {
    bail!("仅支持 Windows NTFS 软链接")
}

#[cfg(windows)]
pub(super) fn is_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    fs::symlink_metadata(path)
        .map(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        .unwrap_or(false)
}

#[cfg(not(windows))]
pub(super) fn is_reparse_point(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.is_symlink())
        .unwrap_or(false)
}

fn write_junction_manifest(m: &JunctionManifest) -> Result<()> {
    let path = Path::new(&m.move_dir).join("manifest.json");
    let data = serde_json::to_string_pretty(m)?;
    let tmp = path.with_extension("tmp");
    let mut f = fs::File::create(&tmp)?;
    std::io::Write::write_all(&mut f, data.as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, path)?;
    Ok(())
}

pub(super) fn move_dir_with_junction(
    src: &Path,
    moved_root: &Path,
    progress: &CleanupProgress,
) -> Result<JunctionManifest> {
    let meta = fs::symlink_metadata(src)?;
    reject_link(&meta)?;
    if !meta.is_dir() {
        bail!("跨盘软链接仅支持目录，不支持单文件");
    }
    let id = format!(
        "link_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    );
    let move_dir = moved_root.join(&id);
    let safe_name = src
        .file_name()
        .map(|n| sanitize_backup_name(Path::new(n)))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "data".into());
    let dest_data = move_dir.join(safe_name);
    fs::create_dir_all(&move_dir)?;

    let size_bytes = match copy_dir_recursive(src, &dest_data) {
        Ok(n) => n,
        Err(e) => {
            let _ = fs::remove_dir_all(&move_dir);
            return Err(e);
        }
    };
    if progress.cancel.load(Relaxed) {
        let _ = fs::remove_dir_all(&move_dir);
        bail!("已停止迁移，原目录保留未动");
    }

    let staging_name = format!(
        ".sc_old_{}_{}",
        src.file_name().and_then(|n| n.to_str()).unwrap_or("dir"),
        id
    );
    let staging = src.with_file_name(staging_name);
    if let Err(e) = fs::rename(src, &staging) {
        let _ = fs::remove_dir_all(&move_dir);
        bail!("原目录正被程序占用，无法替换（已保留原目录）：{e}");
    }

    if let Err(e) = create_ntfs_junction(src, &dest_data) {
        let _ = fs::rename(&staging, src);
        let _ = fs::remove_dir_all(&move_dir);
        bail!("创建系统软链接失败（已还原原目录）：{e}");
    }

    let manifest = JunctionManifest {
        id,
        created_secs: now_unix_secs(),
        original_path: src.to_string_lossy().into_owned(),
        target_path: dest_data.to_string_lossy().into_owned(),
        move_dir: move_dir.to_string_lossy().into_owned(),
        size_bytes,
    };
    if let Err(e) = write_junction_manifest(&manifest) {
        let _ = fs::remove_dir(src);
        let _ = fs::rename(&staging, src);
        let _ = fs::remove_dir_all(&move_dir);
        return Err(e);
    }
    let _ = fs::remove_dir_all(&staging);
    Ok(manifest)
}

pub fn list_junctions() -> Vec<JunctionManifest> {
    let mut out = Vec::new();
    for drv in list_windows_drives() {
        let root = drv.root.join(MOVED_DIR_NAME);
        let Ok(rd) = fs::read_dir(root) else { continue };
        for ent in rd.flatten() {
            let mf = ent.path().join("manifest.json");
            if let Ok(raw) = fs::read_to_string(mf)
                && let Ok(parsed) = serde_json::from_str::<JunctionManifest>(&raw)
                && Path::new(&parsed.move_dir) == ent.path()
                && parsed.id.starts_with("link_")
                && Path::new(&parsed.target_path).starts_with(ent.path())
                && crate::rules::check_hard_redline(Path::new(&parsed.original_path)).is_none()
            {
                out.push(parsed);
            }
        }
    }
    out.sort_by_key(|m| std::cmp::Reverse(m.created_secs));
    out
}

pub fn junction_is_active(m: &JunctionManifest) -> bool {
    let orig = Path::new(&m.original_path);
    let target = Path::new(&m.target_path);
    target.is_dir() && is_reparse_point(orig)
}

pub fn restore_junction(manifest: &JunctionManifest, progress: &CleanupProgress) -> Result<u64> {
    let orig = Path::new(&manifest.original_path);
    let target = Path::new(&manifest.target_path);
    let move_dir = Path::new(&manifest.move_dir);
    if crate::rules::check_hard_redline(orig).is_some() {
        bail!("恢复目标触发安全红线");
    }
    if !target.is_dir() || is_reparse_point(target) {
        bail!("目标盘数据目录缺失或异常，已中止还原");
    }
    if let Some(root) = volume_root_of(orig)
        && let Some(space) = query_fs_space(&root)
        && space.avail < manifest.size_bytes.saturating_add(128 * 1024 * 1024)
    {
        bail!(
            "原盘剩余空间不足以迁回（需要至少 {}）",
            space_core::model::format_bytes(manifest.size_bytes)
        );
    }

    let had_link = is_reparse_point(orig);
    if orig.exists() && !had_link {
        bail!("原路径已被普通文件夹或文件占用，请先手动处理后再迁回");
    }
    if had_link {
        fs::remove_dir(orig)?;
    }

    match copy_dir_recursive(target, orig) {
        Ok(bytes) => {
            if !progress.cancel.load(Relaxed) {
                let _ = fs::remove_dir_all(move_dir);
            }
            Ok(bytes)
        }
        Err(e) => {
            let _ = fs::remove_dir_all(orig);
            if had_link {
                let _ = create_ntfs_junction(orig, target);
            }
            Err(e)
        }
    }
}
