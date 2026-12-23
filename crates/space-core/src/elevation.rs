use std::path::{Path, PathBuf};

pub fn app_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("SpaceCleaner");
        }
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".spacecleaner")
}

#[cfg(windows)]
pub fn is_elevated() -> bool {
    use std::mem::size_of;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&mut elev as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// Launches an elevated copy of the current executable via UAC (`ShellExecuteW` "runas").
/// Must be called from a background thread so the GPUI UI/D3D11 thread never blocks during UAC.
#[cfg(windows)]
pub fn relaunch_as_admin(working_dir: Option<&Path>) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = std::env::current_exe()?;
    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let params: Vec<u16> = "--elevated\0".encode_utf16().collect();
    let dir_wide: Option<Vec<u16>> = working_dir
        .map(|p| p.as_os_str().encode_wide().chain(Some(0)).collect());
    let dir_ptr = dir_wide.as_ref().map_or(null(), |v| v.as_ptr());

    let res = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            dir_ptr,
            SW_SHOWNORMAL,
        )
    };
    let code = res as isize;
    if code <= 32 {
        let msg = if code == 5 {
            "已取消 UAC 管理员授权或权限被拒绝"
        } else {
            "启动管理员进程失败"
        };
        return Err(std::io::Error::other(format!("{msg} (code={code})")));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn relaunch_as_admin(_working_dir: Option<&Path>) -> std::io::Result<()> {
    Ok(())
}
