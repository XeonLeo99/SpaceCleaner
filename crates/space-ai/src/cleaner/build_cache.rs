//! Only purge files from an approved build-cache layout in the original scan.
//! Never discover removal targets by walking a live directory recursively.
use super::*;
use crate::dev_cache;
use anyhow::{Context, ensure};
use space_core::model::{Node, Tree};

fn checked_entry(path: &Path, n: &Node) -> Result<FileIdentity> {
    validate_cleanup_target(path)?;
    let (identity, meta) = inspect_target(path)?;
    ensure!(n.is_dir() == meta.is_dir(), "文件类型已变化");
    if n.is_dir() {
        let count = fs::read_dir(path)?.try_fold(0usize, |total, e| e.map(|_| total + 1))?;
        ensure!(count == n.children.len(), "目录中有文件增减");
    } else {
        let modified = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        ensure!(
            meta.is_file() && meta.len() == n.apparent && n.mtime > 0 && modified == n.mtime,
            "缓存文件已变化"
        );
    }
    Ok(identity)
}

#[cfg(windows)]
fn remove_checked(path: &Path, id: FileIdentity, n: &Node) -> Result<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FileDispositionInfo,
        GetFileInformationByHandle, SetFileInformationByHandle,
    };
    // Refuse in-use files. Mark the verified handle, never delete a path that
    // could have been replaced after inspection. Nonempty directories fail.
    let file = fs::File::options()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    reject_link(&meta)?;
    ensure!(
        handle_id(&file)? == id && meta.is_dir() == n.is_dir(),
        "缓存已被替换"
    );
    if !n.is_dir() {
        ensure!(
            meta.len() == n.apparent
                && meta
                    .modified()?
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_secs() as i64
                    == n.mtime,
            "缓存已被改写"
        );
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: the buffer is initialized by a successful call on this live handle.
        unsafe {
            if GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            ensure!(info.assume_init().nNumberOfLinks == 1, "已跳过硬链接");
        }
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: FileDispositionInfo takes a FILE_DISPOSITION_INFO of this exact size.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn remove_checked(_: &Path, _: FileIdentity, _: &Node) -> Result<()> {
    bail!("仅支持 Windows")
}

pub(super) fn purge(
    item: &CleanupJobItem,
    tree: Option<&Tree>,
    progress: &CleanupProgress,
) -> Result<String> {
    let tree = tree.context("缺少原始扫描记录")?;
    let root = tree
        .find_node_by_path(&item.path)
        .context("缓存不在扫描范围内")?;
    ensure!(
        tree.path_of(root) == item.path && dev_cache::verified(tree, root).is_some(),
        "无法确认这是构建缓存，已跳过"
    );
    item.recheck()?;
    #[cfg(windows)]
    let _download_guard = if tree.nodes[root as usize].lname() == "files-2.1" {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = item
            .path
            .parent()
            .context("未找到 Gradle 目录")?
            .join("modules-2.lock");
        validate_cleanup_target(&lock)?;
        Some(
            fs::File::options()
                .read(true)
                .share_mode(0)
                .open(lock)
                .context("Gradle 正在使用下载缓存，已跳过")?,
        )
    } else {
        None
    };
    let mut entries = Vec::new();
    for id in tree.subtree(root) {
        ensure!(!progress.cancel.load(Relaxed), "已停止，文件未改动");
        let path = tree.path_of(id);
        let n = &tree.nodes[id as usize];
        let identity =
            checked_entry(&path, n).context("缓存已变动或正在使用，停止构建后请重新扫描")?;
        #[cfg(windows)]
        if !n.is_dir() && n.lname().ends_with(".lock") {
            use std::os::windows::fs::OpenOptionsExt;
            fs::File::options()
                .read(true)
                .share_mode(0)
                .open(&path)
                .context("项目正在使用这份缓存，已跳过")?;
        }
        entries.push((id, identity));
    }
    item.recheck()?;
    let mut removed = 0;
    for (id, identity) in entries.into_iter().rev() {
        ensure!(
            !progress.cancel.load(Relaxed),
            "已停止，已清除 {removed} 个文件"
        );
        let n = &tree.nodes[id as usize];
        // Keep the cache root except for atomic Gradle transform entries:
        // an empty transform directory can be mistaken for a completed result.
        if id == root && tree.nodes[n.parent as usize].lname() != "transforms" {
            continue;
        }
        let path = tree.path_of(id);
        ensure!(
            file_identity(&item.path)? == item.expected_identity()?,
            "缓存目录已被替换，已停止"
        );
        remove_checked(&path, identity, n)
            .with_context(|| format!("文件被占用或已变化，已停止。已清除 {removed} 个文件"))?;
        if !n.is_dir() {
            removed += 1;
        }
    }
    Ok(format!("已清除 {removed} 个缓存文件，未创建备份"))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn purge_only_confirmed_scanned_cache_without_copying_data() {
        // Use a private fixture outside AppData/Temp (managed, never eligible).
        let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let cache = dir.path().join("gradle/caches/8.11/generated-gradle-jars");
        fs::create_dir_all(&cache).unwrap();
        let jar = cache.join("gradle-api-8.11.jar");
        let lock = cache.join("generated-gradle-jars.lock");
        let other = dir.path().join("work.txt");
        fs::write(&jar, vec![3u8; 1 << 20]).unwrap();
        fs::write(&lock, b"lock").unwrap();
        fs::write(&other, b"keep").unwrap();
        let scan = || {
            Tree::from_scan(
                space_core::scan::scan_path(dir.path(), Default::default())
                    .root
                    .unwrap(),
                dir.path().into(),
            )
        };
        let job = |path: &Path| {
            let (identity, meta) = inspect_target(path).unwrap();
            CleanupJobItem {
                path: path.into(),
                action: CleanupActionKind::PurgeBuildCache,
                title: "Gradle".into(),
                estimated_bytes: 1 << 20,
                scanned: Some(ScannedTarget {
                    identity: Some(identity),
                    modified: meta
                        .modified()
                        .unwrap()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs() as i64,
                    is_dir: meta.is_dir(),
                    len: meta.len(),
                }),
            }
        };
        let tree = scan();
        let progress = CleanupProgress::default();
        let target = job(&cache);
        assert!(purge(&target, None, &progress).is_err());
        assert!(purge(&job(&other), Some(&tree), &progress).is_err());
        let new = cache.join("new.txt");
        fs::write(&new, b"do not remove").unwrap();
        assert!(purge(&target, Some(&tree), &progress).is_err());
        assert!(new.exists() && lock.exists() && jar.exists());
        fs::remove_file(new).unwrap();
        let tree = scan();
        let target = job(&cache);
        let held = fs::File::open(&lock).unwrap();
        assert!(purge(&target, Some(&tree), &progress).is_err());
        assert!(jar.exists());
        drop(held);
        progress.cancel.store(true, Relaxed);
        assert!(purge(&target, Some(&tree), &progress).is_err());
        assert!(jar.exists());
        progress.cancel.store(false, Relaxed);
        let report = execute_scanned_batch(&[target], &progress, Some(&tree));
        assert!(report.outcomes[0].ok, "{:?}", report.outcomes);
        assert!(report.backup_id.is_none() && cache.is_dir() && !jar.exists() && !lock.exists());
        assert_eq!(fs::read(other).unwrap(), b"keep");
    }
}
