#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod markdown;
mod theme;
mod treemap;
mod views;

use app::SpaceCleanerApp;
use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_platform::application;

#[cfg(windows)]
fn bring_process_window_to_front() {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
        SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
    };

    unsafe extern "system" fn activate_owned_wnd(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let target_pid = lparam as u32;
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == target_pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            unsafe {
                ShowWindow(hwnd, SW_SHOWNORMAL);
                BringWindowToTop(hwnd);
                SetForegroundWindow(hwnd);
            }
            return 0;
        }
        1
    }

    let pid = unsafe { GetCurrentProcessId() };
    unsafe {
        EnumWindows(Some(activate_owned_wnd), pid as LPARAM);
    }
}

#[cfg(not(windows))]
fn bring_process_window_to_front() {}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1340.0), px(840.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(780.), px(490.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("SpaceCleaner".into()),
                    ..Default::default()
                }),
                focus: true,
                ..Default::default()
            },
            |window, cx| {
                let app = cx.new(SpaceCleanerApp::new);
                window.focus(&app.read(cx).focus_handle.clone(), cx);
                window.activate_window();
                window.defer(cx, |window, _cx| {
                    window.activate_window();
                    bring_process_window_to_front();
                });
                let weak = app.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    weak.update(cx, |a, cx| {
                        if a.cleanup_busy {
                            a.close_pending = true;
                            cx.notify();
                            false
                        } else {
                            if let Some(p) = &a.ai_progress {
                                p.cancel.stop();
                            }
                            true
                        }
                    })
                    .unwrap_or(true)
                });
                app
            },
        )
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _window_id| {
            cx.quit();
        })
        .detach();
        cx.activate(true);
        bring_process_window_to_front();
    });
}
