#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod markdown;
mod theme;
mod treemap;
mod views;

use app::SpaceCleanerApp;
use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_platform::application;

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
    });
}
