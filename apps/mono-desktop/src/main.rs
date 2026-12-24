//! Mono desktop client.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_identity;
mod assets;
mod autostart;
mod backdrop;
mod contract;
mod file_open;
mod gpu_fx;
mod hotkeys;
mod i18n;
mod image_cache;
mod instance;
mod logging;
mod media;
mod runtime;
mod smooth_scroll;
mod state;
mod theme;
mod touch;
mod tray;
mod ui;
mod updater;
mod webview_login;
mod win7_compat;

rust_i18n::i18n!("locales", fallback = "en");

use std::sync::Arc;

use gpui_kit::*;

pub const APP_VERSION: &str = match option_env!("MONO_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

thread_local! {
    static CONTROL: std::cell::RefCell<Option<mono_runtime::ipc::Host>> = const { std::cell::RefCell::new(None) };
}

/// There is no window yet, so without this a failed start looks like nothing
/// happened at all.
fn show_startup_error(error: &anyhow::Error) {
    i18n::init_from_settings();
    let text = rust_i18n::t!("state.start_failed", error = format!("{error:#}"));
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{
            MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
        };
        use windows::core::{HSTRING, w};
        MessageBoxW(
            None,
            &HSTRING::from(text.as_ref()),
            w!("Mono"),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
    #[cfg(not(windows))]
    eprintln!("{text}");
}

fn main() {
    logging::init();
    if let Err(errors) = mono_contract::verify_release_parity(&contract::DesktopPlatform) {
        log::error!("contract parity check failed:\n{}", errors.join("\n"));
    }
    win7_compat::init();

    // Must run before single-instance locking or window creation: Velopack
    // invokes the binary with internal lifecycle hook flags during install,
    // update, and uninstall, and auto-applies staged updates on startup.
    updater::init_velopack();

    let Some(_instance_guard) = instance::acquire() else {
        file_open::forward_to_running_instance();
        return;
    };
    match mono_runtime::ipc::Host::start() {
        Ok(host) => CONTROL.set(Some(host)),
        Err(e) => {
            log::error!("Cannot start Mono runtime: {e:#}");
            if !autostart::launched_at_boot() {
                show_startup_error(&e);
            }
            return;
        }
    }

    // Must run before any window exists.
    app_identity::register();

    // Resolve the UI language before the first frame (and before gpui-kit's
    // own localized component strings are used).
    i18n::init_from_settings();

    gpui_kit::application()
        .with_assets(assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            theme::init(cx);
            ui::bind_keys(cx);

            // Used by `img()` to fetch cover art.
            match reqwest_client::ReqwestClient::user_agent(&format!("Mono/{APP_VERSION}")) {
                Ok(client) => cx.set_http_client(Arc::new(client)),
                Err(e) => log::error!("http client: {e}"),
            }

            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let launched_at_boot = autostart::launched_at_boot();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1240.), px(820.)), cx)),
                window_min_size: Some(size(px(960.), px(640.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Mono".into()),
                    ..gpui_kit::component::TitleBar::title_bar_options()
                }),
                app_owns_titlebar_drag: true,
                // Keep visible lyrics scrolling at full display refresh rate even
                // when another window is focused (hidden/minimized windows still
                // stop requesting frames in `MonoApp::render` / `render_lyrics`).
                inactive_frame_interval: None,
                show: !launched_at_boot,
                focus: !launched_at_boot,
                ..Default::default()
            };
            let opened = cx.open_window(options, |window, cx| {
                let view = cx.new(|cx| ui::MonoApp::new(window, cx));
                if !launched_at_boot {
                    view.read(cx).focus_handle(cx).focus(window, cx);
                }
                cx.new(|cx| {
                    let root = base::Root::new(view, window, cx);
                    // MonoApp paints the main window tint above the native backdrop.
                    #[cfg(windows)]
                    let root = root.bg(transparent_black());
                    root
                })
            });
            if let Err(e) = opened {
                log::error!("failed to open window: {e}");
                cx.quit();
            }
            if !launched_at_boot {
                cx.activate(true);
            }
        });

    // Release the profile lock here, not in a thread-local destructor that
    // would run in the middle of process teardown.
    drop(CONTROL.take());
}
