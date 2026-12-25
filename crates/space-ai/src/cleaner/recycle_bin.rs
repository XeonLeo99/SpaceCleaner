use super::{FileIdentity, check_subtree, file_identity, validate_cleanup_target};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// A Shell-identified item currently present in the Windows Recycle Bin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecycleEntry {
    /// Hex-encoded absolute Shell PIDL. This is an opaque identity, not a path.
    pub id: String,
    pub name: String,
    pub original_path: String,
    pub size: Option<u64>,
    pub deleted_secs: Option<i64>,
}

/// Validates hard redlines + canonical path escape, then moves a single file/dir to Windows Recycle Bin.
pub fn safe_recycle_path(path: &Path) -> Result<()> {
    let valid = validate_cleanup_target(path)?;
    recycle_checked(&valid, file_identity(&valid)?)
}

pub(super) fn recycle_checked(valid: &Path, expected: FileIdentity) -> Result<()> {
    check_subtree(valid)?;
    move_to_recycle_bin(valid, expected)
}

#[cfg(windows)]
fn move_to_recycle_bin(path: &Path, expected: FileIdentity) -> Result<()> {
    use anyhow::Context;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        BHID_Transfer, FOLDERID_RecycleBinFolder, IShellItem, ITransferSource, KF_FLAG_DEFAULT,
        SHCreateItemFromParsingName, SHGetKnownFolderItem, TSF_NORMAL,
    };
    use windows::core::HSTRING;

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // Balance both S_OK and S_FALSE, after dropping all Shell objects.
            unsafe { CoUninitialize() }
        }
    }

    // SAFETY: all Shell objects and the COM guard stay on the calling thread.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        let _apartment = Apartment;
        let bin: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)
                .context("无法打开系统回收站")?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let source: ITransferSource = item.GetParent()?.BindToHandler(None, &BHID_Transfer)?;
        if file_identity(path)? != expected {
            bail!("目标已被替换，已取消移入回收站");
        }
        // RecycleItem requires a recycle destination and returns the recycled item.
        // Never issue a delete request, even when this provider cannot recycle.
        source
            .RecycleItem(&item, &bin, TSF_NORMAL.0 as u32)
            .map_err(|e| anyhow::anyhow!("系统不支持回收此项目或移入回收站失败：{e}"))?;
        if path.try_exists()? {
            bail!("回收后原路径仍存在，无法确认操作完成");
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn move_to_recycle_bin(_path: &Path, _expected: FileIdentity) -> Result<()> {
    bail!("仅支持 Windows 回收站")
}

#[cfg(windows)]
mod shell_bin {
    use super::*;
    use anyhow::Context;
    use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
    use windows::Win32::Storage::EnhancedStorage::{PKEY_FileName, PKEY_Size};
    use windows::Win32::System::Com::{
        COINIT, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        BHID_EnumItems, BHID_SFObject, CSIDL_BITBUCKET, FOF_NOCONFIRMATION, FOF_NOERRORUI,
        FOF_RENAMEONCOLLISION, FOF_SILENT, FOFX_EARLYFAILURE, FOLDERID_RecycleBinFolder,
        IEnumIDList, IEnumShellItems, IFileOperation, IShellFolder, IShellItem, IShellItem2,
        KF_FLAG_DEFAULT, SHCONTF_FOLDERS, SHCONTF_INCLUDEHIDDEN, SHCONTF_INCLUDESUPERHIDDEN,
        SHCONTF_NONFOLDERS, SHCreateItemFromParsingName, SHCreateItemWithParent,
        SHGetDesktopFolder, SHGetFolderLocation, SHGetIDListFromObject, SHGetKnownFolderItem,
        SHQUERYRBINFO, SHQueryRecycleBinW, SIGDN_PARENTRELATIVEEDITING,
    };
    use windows::core::{HSTRING, Interface, PCWSTR};

    struct Apartment {
        uninit: bool,
    }
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.uninit {
                unsafe { CoUninitialize() }
            }
        }
    }

    fn initialize_with(mode: COINIT) -> Result<Apartment> {
        let hr = unsafe { CoInitializeEx(None, mode) };
        if hr == RPC_E_CHANGED_MODE {
            return Ok(Apartment { uninit: false });
        }
        hr.ok().context("初始化回收站 Shell COM apartment 失败")?;
        Ok(Apartment { uninit: true })
    }

    fn initialize() -> Result<Apartment> {
        initialize_with(COINIT_APARTMENTTHREADED)
    }

    fn bin() -> Result<IShellItem> {
        unsafe { SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None) }
            .context("无法打开系统回收站")
    }

    fn identity(item: &IShellItem) -> Result<String> {
        let pidl =
            unsafe { SHGetIDListFromObject(item) }.context("读取回收站项目 Shell identity 失败")?;
        anyhow::ensure!(!pidl.is_null(), "无法识别回收站项目");
        let size = unsafe { windows::Win32::UI::Shell::ILGetSize(Some(pidl)) } as usize;
        if size < 4 || size > 1024 * 1024 {
            unsafe { CoTaskMemFree(Some(pidl.cast())) };
            bail!("回收站项目 PIDL 长度无效");
        }
        let bytes = unsafe { std::slice::from_raw_parts(pidl.cast::<u8>(), size) };
        let id = format!("pidl:{}", hex_encode(bytes));
        unsafe { CoTaskMemFree(Some(pidl.cast())) };
        Ok(id)
    }

    fn hex_encode(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
        out
    }

    fn decode_id(id: &str) -> Result<Vec<u8>> {
        let raw = id
            .strip_prefix("pidl:")
            .ok_or_else(|| anyhow::anyhow!("回收站项目标识格式无效"))?;
        if raw.len() < 8
            || raw.len() > 2 * 1024 * 1024
            || raw.len() % 2 != 0
            || !raw.bytes().all(|b| b.is_ascii_hexdigit())
        {
            bail!("回收站项目标识格式无效");
        }
        let mut bytes = Vec::with_capacity(raw.len() / 2);
        for pair in raw.as_bytes().chunks_exact(2) {
            let s = std::str::from_utf8(pair)?;
            bytes.push(u8::from_str_radix(s, 16)?);
        }
        // Absolute PIDLs terminate with a zero-sized ITEMIDLIST. Reject malformed lengths.
        if bytes.len() < 4 || bytes[bytes.len() - 2..] != [0, 0] {
            bail!("回收站项目 Shell identity 无效");
        }
        Ok(bytes)
    }

    fn take_string(value: windows::core::PWSTR) -> Option<String> {
        if value.is_null() {
            return None;
        }
        // Shell strings are allocated with the COM task allocator.
        unsafe {
            let text = value.to_string().ok();
            CoTaskMemFree(Some(value.0.cast()));
            text.filter(|s| !s.is_empty())
        }
    }

    fn properties(item: &IShellItem, id: String) -> Result<RecycleEntry> {
        use windows::Win32::Foundation::PROPERTYKEY;
        use windows::Win32::Storage::EnhancedStorage::PKEY_ItemNameDisplay;
        use windows::Win32::UI::Shell::{PID_DISPLACED_DATE, PID_DISPLACED_FROM, PSGUID_DISPLACED};
        let item2: IShellItem2 = item.cast().context("无法读取回收站项目属性接口")?;
        let from_key = PROPERTYKEY {
            fmtid: PSGUID_DISPLACED,
            pid: PID_DISPLACED_FROM,
        };
        let date_key = PROPERTYKEY {
            fmtid: PSGUID_DISPLACED,
            pid: PID_DISPLACED_DATE,
        };
        let deleted_from = unsafe { item2.GetString(&from_key) }
            .ok()
            .and_then(take_string);
        let name = unsafe { item2.GetString(&PKEY_FileName) }
            .ok()
            .and_then(take_string)
            .filter(|s| !s.starts_with("$R"))
            .or_else(|| {
                unsafe { item.GetDisplayName(SIGDN_PARENTRELATIVEEDITING) }
                    .ok()
                    .and_then(take_string)
            })
            .or_else(|| {
                unsafe { item2.GetString(&PKEY_ItemNameDisplay) }
                    .ok()
                    .and_then(take_string)
            })
            .context("无法读取原文件名")?;
        anyhow::ensure!(
            Path::new(&name).file_name() == Some(std::ffi::OsStr::new(&name))
                && !name.contains([':', '/', '\\']),
            "无效的回收站文件名"
        );
        let original_path = deleted_from
            .filter(|s| Path::new(s).is_absolute())
            .map(|s| Path::new(&s).join(&name).display().to_string())
            .unwrap_or_default();
        let size = unsafe { item2.GetUInt64(&PKEY_Size) }.ok();
        let deleted_secs = unsafe { item2.GetFileTime(&date_key) }.ok().and_then(|ft| {
            let ticks = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
            i64::try_from(ticks / 10_000_000)
                .ok()
                .map(|s| s - 11_644_473_600)
        });
        Ok(RecycleEntry {
            id,
            name,
            original_path,
            size,
            deleted_secs,
        })
    }

    fn items_via_bhid(bin: &IShellItem) -> Result<Vec<IShellItem>> {
        let enumerator: IEnumShellItems =
            unsafe { bin.BindToHandler(None, &BHID_EnumItems) }.context("无法枚举系统回收站")?;
        let mut result = Vec::new();
        loop {
            let mut slot = [None];
            let mut fetched = 0u32;
            match unsafe { enumerator.Next(&mut slot, Some(&mut fetched)) } {
                Ok(()) => {
                    if fetched == 0 {
                        break;
                    }
                    match slot[0].take() {
                        Some(item) => result.push(item),
                        None => break,
                    }
                }
                Err(e) if e.code().0 as u32 == 1 => break,
                Err(e) => return Err(e).context("枚举回收站项目失败"),
            }
        }
        Ok(result)
    }

    fn items_via_folder(
        folder: &IShellFolder,
        parent_pidl: Option<*const windows::Win32::UI::Shell::Common::ITEMIDLIST>,
    ) -> Result<Vec<IShellItem>> {
        let flags = (SHCONTF_FOLDERS.0
            | SHCONTF_NONFOLDERS.0
            | SHCONTF_INCLUDEHIDDEN.0
            | SHCONTF_INCLUDESUPERHIDDEN.0) as u32;
        let mut enum_list: Option<IEnumIDList> = None;
        unsafe { folder.EnumObjects(HWND::default(), flags, &mut enum_list) }
            .ok()
            .context("无法读取回收站目录对象")?;
        let Some(enum_list) = enum_list else {
            return Ok(Vec::new());
        };
        let mut result = Vec::new();
        loop {
            let mut slot = [std::ptr::null_mut()];
            let mut fetched = 0u32;
            let hr = unsafe { enum_list.Next(&mut slot, Some(&mut fetched)) };
            if hr.is_err() || hr.0 == 1 || fetched == 0 || slot[0].is_null() {
                break;
            }
            let child_pidl = slot[0];
            let item =
                unsafe { SHCreateItemWithParent::<_, IShellItem>(parent_pidl, folder, child_pidl) };
            unsafe { CoTaskMemFree(Some(child_pidl.cast())) };
            if let Ok(item) = item {
                result.push(item);
            }
        }
        Ok(result)
    }

    fn items(bin: &IShellItem) -> Result<Vec<IShellItem>> {
        if let Ok(found) = items_via_bhid(bin)
            && !found.is_empty()
        {
            return Ok(found);
        }
        if let Ok(folder) = unsafe { bin.BindToHandler::<_, IShellFolder>(None, &BHID_SFObject) }
            && let Ok(found) = items_via_folder(&folder, None)
            && !found.is_empty()
        {
            return Ok(found);
        }
        if let Ok(desktop) = unsafe { SHGetDesktopFolder() }
            && let Ok(bin_pidl) =
                unsafe { SHGetFolderLocation(None, CSIDL_BITBUCKET as i32, None, 0) }
        {
            let folder_res: Result<IShellFolder> = unsafe {
                desktop
                    .BindToObject::<Option<&windows::Win32::System::Com::IBindCtx>, IShellFolder>(
                        bin_pidl, None,
                    )
            }
            .map_err(Into::into);
            let found = folder_res
                .and_then(|folder| items_via_folder(&folder, Some(bin_pidl.cast_const())));
            unsafe { CoTaskMemFree(Some(bin_pidl.cast())) };
            if let Ok(items) = found
                && !items.is_empty()
            {
                return Ok(items);
            }
        }
        items_via_bhid(bin)
    }

    fn query_recycle_count() -> Option<(i64, i64)> {
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            i64Size: 0,
            i64NumItems: 0,
        };
        unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.ok()?;
        Some((info.i64NumItems, info.i64Size))
    }

    fn list_in_mode(mode: COINIT) -> Result<(Vec<RecycleEntry>, usize)> {
        let _apartment = initialize_with(mode)?;
        let bin = bin()?;
        let mut entries = Vec::new();
        let mut skipped = 0;
        for item in items(&bin)? {
            match identity(&item).and_then(|id| properties(&item, id)) {
                Ok(entry) => entries.push(entry),
                Err(_) => skipped += 1,
            }
        }
        entries.sort_by_key(|e| std::cmp::Reverse(e.deleted_secs));
        Ok((entries, skipped))
    }

    fn index_bin() -> Result<std::collections::HashMap<String, (IShellItem, RecycleEntry)>> {
        let bin = bin()?;
        let mut map = std::collections::HashMap::new();
        for item in items(&bin)? {
            if let Ok(key) = identity(&item)
                && let Ok(entry) = properties(&item, key.clone())
            {
                map.insert(key, (item, entry));
            }
        }
        Ok(map)
    }

    pub(super) fn list() -> Result<(Vec<RecycleEntry>, usize)> {
        let res = list_in_mode(COINIT_APARTMENTTHREADED)?;
        if res.0.is_empty() && res.1 == 0 {
            if let Some((num_items, num_bytes)) = query_recycle_count()
                && num_items > 0
            {
                if let Ok(mta_res) = std::thread::spawn(|| list_in_mode(COINIT_MULTITHREADED))
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("回收站读取线程异常")))
                    && (!mta_res.0.is_empty() || mta_res.1 > 0)
                {
                    return Ok(mta_res);
                }
                anyhow::bail!(
                    "检测到系统回收站存在 {num_items} 个项目（共 {}），但当前进程无法通过 Shell 枚举（请确认是否以其他账户或提权方式运行）",
                    space_core::model::format_bytes(num_bytes.max(0) as u64)
                );
            }
        }
        Ok(res)
    }

    pub(super) fn apply(expected: &RecycleEntry, permanent: bool) -> Result<()> {
        apply_batch(std::slice::from_ref(expected), permanent)?;
        Ok(())
    }

    pub(super) fn apply_batch(expected: &[RecycleEntry], permanent: bool) -> Result<usize> {
        anyhow::ensure!(!expected.is_empty(), "请先选择要处理的回收站项目");
        let _apartment = initialize()?;
        let live = index_bin()?;
        let mut targets = Vec::with_capacity(expected.len());
        let mut expected_keys = std::collections::HashSet::with_capacity(expected.len());
        for want in expected {
            let wanted = format!("pidl:{}", hex_encode(&decode_id(&want.id)?));
            anyhow::ensure!(expected_keys.insert(wanted.clone()), "存在重复的回收站项目");
            let (item, entry) = live
                .get(&wanted)
                .ok_or_else(|| anyhow::anyhow!("回收站项目已不存在或标识不匹配：{}", want.name))?;
            anyhow::ensure!(
                entry == want,
                "回收站项目已变化，请刷新后重试：{}",
                want.name
            );
            targets.push((item, entry));
        }
        let operation: IFileOperation = unsafe {
            windows::Win32::System::Com::CoCreateInstance(
                &windows::Win32::UI::Shell::FileOperation,
                None,
                windows::Win32::System::Com::CLSCTX_ALL,
            )
        }
        .context("无法创建回收站操作")?;
        unsafe {
            operation.SetOperationFlags(
                FOF_SILENT
                    | FOF_NOCONFIRMATION
                    | FOF_NOERRORUI
                    | FOF_RENAMEONCOLLISION
                    | FOFX_EARLYFAILURE,
            )
        }
        .context("配置回收站操作失败")?;
        for &(item, entry) in &targets {
            if permanent {
                // Delete only the live virtual Shell item, never its original path.
                unsafe { operation.DeleteItem(item, None) }.context("无法彻底删除此项目")?;
            } else {
                let original = Path::new(&entry.original_path);
                anyhow::ensure!(
                    original.is_absolute(),
                    "找不到原位置，请在 Windows 回收站中还原：{}",
                    entry.name
                );
                let parent = original.parent().context("缺少原目录")?;
                let destination: IShellItem =
                    unsafe { SHCreateItemFromParsingName(&HSTRING::from(parent), None) }
                        .with_context(|| format!("原目录已移动或不存在：{}", parent.display()))?;
                unsafe {
                    operation.MoveItem(item, &destination, &HSTRING::from(&entry.name), None)
                }
                .context("无法还原此项目")?;
            }
        }
        unsafe { operation.PerformOperations() }.context("Windows 未完成回收站操作")?;
        anyhow::ensure!(
            !unsafe { operation.GetAnyOperationsAborted()? }.as_bool(),
            "Windows 已取消操作"
        );
        for other in items(&bin()?)? {
            anyhow::ensure!(
                !expected_keys.contains(&identity(&other)?),
                "仍有项目留在回收站中，请刷新后重试"
            );
        }
        Ok(targets.len())
    }
}

/// Enumerate items from the current user's Windows Recycle Bin.
pub fn list_recycle_bin() -> Result<(Vec<RecycleEntry>, usize)> {
    #[cfg(windows)]
    {
        shell_bin::list()
    }
    #[cfg(not(windows))]
    {
        bail!("仅支持 Windows 回收站")
    }
}

/// Revalidate the selected Shell snapshot before moving or removing the item.
pub fn apply_recycle_item(entry: &RecycleEntry, permanent: bool) -> Result<()> {
    #[cfg(windows)]
    {
        shell_bin::apply(entry, permanent)
    }
    #[cfg(not(windows))]
    {
        let _ = (entry, permanent);
        bail!("仅支持 Windows 回收站")
    }
}

/// Revalidate a batch of selected Shell snapshots and restore or purge them in one Shell operation.
pub fn apply_recycle_items(entries: &[RecycleEntry], permanent: bool) -> Result<usize> {
    #[cfg(windows)]
    {
        shell_bin::apply_batch(entries, permanent)
    }
    #[cfg(not(windows))]
    {
        let _ = (entries, permanent);
        bail!("仅支持 Windows 回收站")
    }
}
