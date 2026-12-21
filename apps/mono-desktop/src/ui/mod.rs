mod accounts;
mod audio_controls;
mod charts;
mod collection;
mod comments;
mod crystal_cover;
mod desktop_lyrics;
pub(crate) mod dynamic;
mod home;
mod local_tools;
mod login;
mod lyrics;
mod lyrics_engine;
mod lyrics_stage;
mod mini;
pub(crate) mod motion;
mod player_bar;
#[cfg(windows)]
mod touchpad;
mod playlist_picker;
mod queue;
mod search;
mod search_box;
mod selection;
mod settings;
mod sidebar;
mod title_bar;
mod track_properties;
mod tracks;
pub mod widgets;

use std::cell::Cell;
use std::rc::Rc;

#[allow(unused_imports)]
use self::widgets::sz;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme, WindowExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;

use crate::state::{AppEvent, AppState, Route};

actions!(
    mono,
    [
        CloseOverlay,
        TogglePlay,
        NextTrack,
        PrevTrack,
        ToggleLyrics,
        ToggleDesktopLyrics,
        ToggleMiniPlayer,
        GoBack,
        FocusSearch,
        OpenSettings,
        CloseSettings,
        CloseAccounts,
        QuitApp
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", CloseOverlay, Some("MonoApp")),
        KeyBinding::new("ctrl-p", TogglePlay, Some("MonoApp")),
        KeyBinding::new("space", TogglePlay, Some("MonoApp && !Input && !PopupMenu")),
        KeyBinding::new("ctrl-right", NextTrack, Some("MonoApp")),
        KeyBinding::new("ctrl-left", PrevTrack, Some("MonoApp")),
        KeyBinding::new("ctrl-l", ToggleLyrics, Some("MonoApp")),
        KeyBinding::new("ctrl-d", ToggleDesktopLyrics, Some("MonoApp")),
        KeyBinding::new("ctrl-m", ToggleMiniPlayer, Some("MonoApp")),
        KeyBinding::new("alt-left", GoBack, Some("MonoApp")),
        KeyBinding::new("ctrl-f", FocusSearch, Some("MonoApp")),
        KeyBinding::new("ctrl-,", OpenSettings, Some("MonoApp")),
        KeyBinding::new("ctrl-q", QuitApp, Some("MonoApp")),
        KeyBinding::new("ctrl-w", CloseSettings, Some("SettingsWindow")),
        KeyBinding::new(
            "escape",
            CloseSettings,
            Some("SettingsWindow && !Input && !PopupMenu"),
        ),
        KeyBinding::new("ctrl-w", CloseAccounts, Some("AccountsWindow")),
        KeyBinding::new(
            "escape",
            CloseAccounts,
            Some("AccountsWindow && !Input && !PopupMenu"),
        ),
    ]);
}

#[cfg(target_os = "windows")]
fn win32_hwnd(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(windows::Win32::Foundation::HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Remove the 1px top border and DWM frame/shadow Windows draws on
/// `WS_OVERLAPPED` popup windows.
#[cfg(target_os = "windows")]
pub(super) fn configure_floating_window(window: &Window) {
    let Some(hwnd) = win32_hwnd(window) else {
        return;
    };
    // Applied from another thread: these calls send WM_NCCALCSIZE / WM_SIZE /
    // WM_MOVE to the window, and sending them while GPUI is inside
    // `open_window` re-enters its window procedure with the app borrowed
    // ("RefCell already borrowed"). Cross-thread, they are handled when the
    // UI thread next pumps messages.
    let hwnd = hwnd.0 as isize;
    let _ = std::thread::Builder::new()
        .name("mono-float-style".into())
        .spawn(move || {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::Graphics::Dwm::{
                DWMNCRP_DISABLED, DWMWA_NCRENDERING_POLICY, DWMWA_WINDOW_CORNER_PREFERENCE,
                DWMWCP_DONOTROUND, DwmSetWindowAttribute,
            };
            use windows::Win32::UI::WindowsAndMessaging::{
                GWL_STYLE, GetWindowLongPtrW, GetWindowThreadProcessId, IsWindow, SWP_FRAMECHANGED,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW,
                SetWindowPos, WS_BORDER, WS_CAPTION, WS_POPUP, WS_THICKFRAME,
            };
            let hwnd = HWND(hwnd as *mut _);
            unsafe {
                if !IsWindow(Some(hwnd)).as_bool() {
                    return;
                }
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid != std::process::id() {
                    return;
                }
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
                let next = (style & !(WS_CAPTION.0 | WS_THICKFRAME.0 | WS_BORDER.0)) | WS_POPUP.0;
                SetWindowLongPtrW(hwnd, GWL_STYLE, next as isize);
                let policy = DWMNCRP_DISABLED;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_NCRENDERING_POLICY,
                    &policy as *const _ as *const _,
                    std::mem::size_of_val(&policy) as u32,
                );
                let corner = DWMWCP_DONOTROUND;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    &corner as *const _ as *const _,
                    std::mem::size_of_val(&corner) as u32,
                );
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        });
}

#[cfg(not(target_os = "windows"))]
pub(super) fn configure_floating_window(_window: &Window) {}

fn hide_window_to_tray(window: &mut Window, cx: &mut App) {
    #[cfg(target_os = "windows")]
    {
        let _ = cx;
        if let Some(hwnd) = win32_hwnd(window) {
            unsafe {
                // Async so Win32 doesn't synchronously re-enter `wnd_proc` while GPUI borrows `App`.
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindowAsync(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                );
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        cx.hide();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = cx;
        window.minimize_window();
    }
}

fn show_window_from_tray(window: &mut Window, cx: &mut App) {
    #[cfg(target_os = "windows")]
    {
        if let Some(hwnd) = win32_hwnd(window) {
            use windows::Win32::UI::WindowsAndMessaging::{
                IsIconic, SW_RESTORE, SW_SHOW, ShowWindowAsync,
            };
            unsafe {
                let cmd = if IsIconic(hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                };
                // Async so Win32 doesn't synchronously re-enter `wnd_proc` while GPUI borrows `App`.
                let _ = ShowWindowAsync(hwnd, cmd);
            }
        }
    }
    cx.activate(true);
    window.activate_window();
}

fn is_window_hidden(window: &Window, hidden_flag: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        if let Some(hwnd) = win32_hwnd(window) {
            use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
            unsafe {
                return !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool();
            }
        }
    }
    let _ = window;
    hidden_flag
}

/// Ask the OS to reclaim unused working-set pages after caches have been trimmed.
fn trim_process_working_set() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::System::Memory::{
            SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;
        let _ = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
    }
}

pub struct MonoApp {
    glass: bool,
    dwm_dark: Option<bool>,
    pub(crate) state: Entity<AppState>,
    focus: FocusHandle,
    search: Entity<InputState>,
    comment_input: Entity<InputState>,
    progress: Entity<SliderState>,
    volume: Entity<SliderState>,
    /// User is dragging the progress slider; don't overwrite it from playback.
    seeking: bool,
    home_scroll: ScrollHandle,
    charts_list: charts::ChartsListState,
    /// Home element under the pointer (drives its hover spring).
    home_hover: Option<SharedString>,
    /// Ambient backdrop of the home hero, tinted by today's lead cover.
    home_backdrop: crate::backdrop::BackdropController,
    track_list: tracks::TrackListState,
    library_grid: Option<collection::LibraryGrid>,
    search_list: search::SearchListState,
    search_box: search_box::SearchBox,
    lyrics: lyrics::LyricsScroll,
    lyrics_reveal: motion::SpringValue,
    bar_cover_bounds: lyrics::BarCoverCell,
    /// Visible fraction of the lyrics page this frame (drives the player bar's
    /// immersive styling).
    lyrics_progress: f32,
    lyrics_cover_bounds: lyrics::BoundsCell,
    flight_active: bool,
    /// Virtualized queue rows. The drawer slides every frame, which changes
    /// the scroll container's bounds and invalidates GPUI's cached scroll
    /// layer; without virtualization every queued track would be rebuilt and
    /// repainted on each frame of the open/close animation.
    queue_list: ListState,
    comments_scroll: ScrollHandle,
    queue_reveal: motion::SpringValue,
    queue_shown: bool,
    play_button_spring: motion::SpringValue,
    play_glyph_spring: motion::SpringValue,
    /// System media controls (SMTC on Windows); `None` if unavailable.
    media: Option<crate::media::MediaKeys>,
    /// System tray icon + context menu; `None` if unavailable.
    tray: Option<crate::tray::TrayController>,
    /// System-wide global hotkeys; `None` if unavailable.
    hotkeys: Option<crate::hotkeys::GlobalHotkeys>,
    /// Set to `true` when explicitly quitting (tray Exit / Ctrl+Q) so
    /// `on_window_should_close` allows the window to close.
    force_quit: Rc<Cell<bool>>,
    /// Tracks whether the window was hidden to the tray.
    window_hidden: Rc<Cell<bool>>,
    /// Tracks minimize/hide transitions for one-shot background memory trimming.
    was_hidden: bool,
    /// True when the window was created with `show: false` (e.g. `--autostart`)
    /// so its first reveal applies GPUI's deferred `initial_placement` instead
    /// of flashing at `CW_USEDEFAULT` via `SW_SHOW`.
    initial_show_pending: bool,
    /// Last `(current_cover, next_cover, ui_scale_bits, device_scale_bits)` prefetched.
    last_prefetched_covers: (Option<String>, Option<String>, u32, u32),
    _system_poll: Task<()>,
    /// Bounded cover-art cache shared by every `img()` in the window.
    image_cache: Entity<crate::image_cache::LruImageCache>,
    cover_viewport: Option<(Size<Pixels>, f32)>,
    resize_idle: Option<Task<()>>,
    /// Cover-derived color-blended ambient backdrop for the now-playing page.
    backdrop: crate::backdrop::BackdropController,
    smooth_scroll: crate::smooth_scroll::SmoothScroll,
    /// Per-frame pacing telemetry (dev only, gated by `MONO_DEV_PERF=1`).
    frame_stats: motion::FrameStats,
    perf_hud: bool,
    /// Open standalone Settings window, if any (single-instance).
    settings_window: Rc<Cell<Option<AnyWindowHandle>>>,
    /// Open standalone Accounts window, if any (single-instance).
    accounts_window: Rc<Cell<Option<AnyWindowHandle>>>,
    main_window: AnyWindowHandle,
    /// Open floating Mini Player window, if any.
    mini_window: Rc<Cell<Option<AnyWindowHandle>>>,
    /// Open floating Desktop Lyrics window, if any.
    desktop_lyrics_window: Rc<Cell<Option<AnyWindowHandle>>>,
    desktop_lyrics_view: Rc<Cell<Option<WeakEntity<desktop_lyrics::DesktopLyricsWindow>>>>,
    desktop_lyrics_open: Rc<Cell<bool>>,
    desktop_lyrics_locked: Rc<Cell<bool>>,
    _touch: Option<crate::touch::WindowsTouch>,
    #[cfg(windows)]
    touchpad: Option<touchpad::PlaybackSwipe>,
    _subscriptions: Vec<Subscription>,
}

impl MonoApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        #[cfg(windows)]
        if let Some(hwnd) = win32_hwnd(window) {
            crate::app_identity::set_window_icons(hwnd);
        }
        crate::instance::register_main_window(window);
        let state = cx.new(AppState::new);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("search.placeholder")));
        let comment_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("comments.input_placeholder")));
        let progress = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.001));
        let (volume_value, global_hotkeys_enabled) = {
            let s = state.read(cx);
            (s.settings.volume, s.settings.global_hotkeys)
        };
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(1.)
                .step(0.01)
                .default_value(volume_value)
        });

        let launched_at_boot = crate::autostart::launched_at_boot();
        let tray = crate::tray::TrayController::new();
        let has_tray = tray.is_some();
        let start_hidden = launched_at_boot && has_tray;

        let force_quit = Rc::new(Cell::new(false));
        let window_hidden = Rc::new(Cell::new(start_hidden));
        let settings_window = Rc::new(Cell::new(None::<AnyWindowHandle>));
        let accounts_window = Rc::new(Cell::new(None::<AnyWindowHandle>));
        let main_window = window.window_handle();
        let mini_window = Rc::new(Cell::new(None::<AnyWindowHandle>));
        let desktop_lyrics_window = Rc::new(Cell::new(None::<AnyWindowHandle>));
        let desktop_lyrics_view = Rc::new(Cell::new(
            None::<WeakEntity<desktop_lyrics::DesktopLyricsWindow>>,
        ));
        let desktop_lyrics_open = Rc::new(Cell::new(false));
        let desktop_lyrics_locked = Rc::new(Cell::new(false));

        // Intercept window close (X button / Alt+F4): persist playback state and
        // hide to the system tray when `close_to_tray` is enabled.
        {
            let state_close = state.clone();
            let force_quit_close = force_quit.clone();
            let hidden_close = window_hidden.clone();
            let settings_close = settings_window.clone();
            let accounts_close = accounts_window.clone();
            let mini_close = mini_window.clone();
            let lyrics_close = desktop_lyrics_window.clone();
            window.on_window_should_close(cx, move |window, cx| {
                let close_to_tray = state_close.update(cx, |s, _| {
                    s.save_playback();
                    s.settings.close_to_tray
                });
                if !force_quit_close.get() && has_tray && close_to_tray {
                    hide_window_to_tray(window, cx);
                    hidden_close.set(true);
                    return false;
                }
                state_close.update(cx, |s, _| {
                    s.stage_pending_auto_update_on_exit();
                    s.prepare_for_quit();
                });
                for slot in [&settings_close, &accounts_close, &mini_close, &lyrics_close] {
                    if let Some(handle) = slot.take() {
                        let _ = handle.update(cx, |_, w, _| w.remove_window());
                    }
                }
                // Let GPUI tear down the window before Win32 destroys `HWND`, avoiding
                // `ERROR_INVALID_WINDOW_HANDLE` (0x80070578 / 0x80040102) in `WindowsWindow::drop`.
                window.remove_window();
                false
            });
        }

        let subscriptions = vec![
            // Back in the foreground: pick up library changes made in other
            // clients (likes, collected playlists / albums …).
            cx.observe_window_activation(window, |this, window, cx| {
                #[cfg(windows)]
                if let Some(pad) = &this.touchpad {
                    pad.activate(window.is_window_active());
                }
                if window.is_window_active() {
                    let glass = glass_enabled();
                    if glass != this.glass {
                        set_glass(window, glass);
                        this.glass = glass;
                        cx.notify();
                    }
                    this.state.update(cx, |s, cx| s.on_window_activated(cx));
                }
            }),
            cx.observe_in(&state, window, |this, _, window, cx| {
                this.sync_volume_and_hotkeys(window, cx);
                if is_window_hidden(window, this.window_hidden.get()) {
                    return;
                }
                this.sync_progress(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(
                &state,
                window,
                |this, _, event: &AppEvent, window, cx| match event {
                    AppEvent::Notify(msg) => {
                        if !this.is_settings_active(cx) {
                            window.push_notification(Notification::new().message(msg.clone()), cx);
                        }
                    }
                    AppEvent::Error(msg) => {
                        if !this.is_settings_active(cx) {
                            window.push_notification(Notification::error(msg.clone()), cx);
                        }
                    }
                    AppEvent::Navigated => {
                        this.home_scroll.set_offset(point(sz(0.), sz(0.)));
                        this.track_list.invalidate();
                    }
                    AppEvent::LanguageChanged => {
                        this.refresh_placeholders(window, cx);
                        this.retranslate_tray();
                        cx.notify();
                    }
                    AppEvent::QuitForUpdate => {
                        this.quit_app(window, cx);
                    }
                    AppEvent::SessionExpired(id) => {
                        let id = *id;
                        let state = this.state.clone();
                        window.push_notification(
                            Notification::warning(
                                t!("state.session_expired", provider = id.name()).into_owned(),
                            )
                            .action(move |_, _, cx| {
                                use gpui_kit::component::button::{Button, ButtonVariants as _};
                                let state = state.clone();
                                let note = cx.entity();
                                Button::new("relogin")
                                    .primary()
                                    .label(t!("state.relogin"))
                                    .on_click(move |_, window, cx| {
                                        note.update(cx, |n, cx| n.dismiss(window, cx));
                                        login::open_login_dialog(state.clone(), id, window, cx);
                                    })
                            }),
                            cx,
                        );
                    }
                },
            ),
            cx.subscribe_in(
                &search,
                window,
                |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        let q = input.read(cx).value().trim().to_string();
                        this.close_search_dropdown(cx);
                        if !q.is_empty() {
                            this.state
                                .update(cx, |s, cx| s.navigate(Route::Search(q), cx));
                        }
                    }
                    InputEvent::Focus => this.search_focused(cx),
                    InputEvent::Change => this.search_changed(window, cx),
                    InputEvent::Blur => {
                        this.search_blurred(window, cx);
                        this.reclaim_root_focus_if_unfocused(window, cx)
                    }
                },
            ),
            cx.subscribe_in(
                &comment_input,
                window,
                |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.submit_comment(input.clone(), window, cx);
                    }
                    InputEvent::Blur => this.reclaim_root_focus_if_unfocused(window, cx),
                    _ => {}
                },
            ),
            cx.subscribe(&progress, |this, _, event: &SliderEvent, cx| match event {
                SliderEvent::Change(_) => this.seeking = true,
                SliderEvent::Release(v) => {
                    this.seeking = false;
                    let ratio = v.end();
                    this.state.update(cx, |s, cx| {
                        let to = s.status.duration.mul_f32(ratio.clamp(0.0, 1.0));
                        s.seek(to, cx);
                    });
                }
            }),
            cx.subscribe(&volume, |this, _, event: &SliderEvent, cx| {
                let (SliderEvent::Change(v) | SliderEvent::Release(v)) = event;
                let v = v.end();
                this.state.update(cx, |s, cx| s.set_volume(v, cx));
            }),
        ];

        // Poll SMTC media keys, system tray events, and global hotkeys.
        let system_poll = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(90))
                    .await;
                if this
                    .update_in(cx, |this, window, cx| this.pump_system(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        let this = Self {
            glass: {
                let enabled = glass_enabled();
                if enabled {
                    set_glass(window, true);
                }
                enabled
            },
            dwm_dark: None,
            state,
            focus: cx.focus_handle(),
            search,
            comment_input,
            progress,
            volume,
            seeking: false,
            home_scroll: ScrollHandle::new(),
            charts_list: charts::ChartsListState::default(),
            home_hover: None,
            home_backdrop: crate::backdrop::BackdropController::new(),
            track_list: tracks::TrackListState::default(),
            library_grid: None,
            search_list: search::SearchListState::default(),
            search_box: Default::default(),
            lyrics: lyrics::LyricsScroll::default(),
            lyrics_reveal: motion::SpringValue::critically_damped(23.),
            bar_cover_bounds: Default::default(),
            lyrics_progress: 0.,
            lyrics_cover_bounds: Default::default(),
            flight_active: false,
            queue_list: ListState::new(0, ListAlignment::Top, sz(80.)),
            comments_scroll: ScrollHandle::new(),
            queue_reveal: motion::SpringValue::critically_damped(30.),
            queue_shown: false,
            play_button_spring: motion::SpringValue::critically_damped(39.),
            play_glyph_spring: motion::SpringValue::critically_damped(62.),
            media: crate::media::MediaKeys::new(window),
            tray,
            hotkeys: crate::hotkeys::GlobalHotkeys::new(global_hotkeys_enabled),
            force_quit,
            window_hidden,
            was_hidden: start_hidden,
            initial_show_pending: launched_at_boot,
            last_prefetched_covers: (None, None, 0, 0),
            _system_poll: system_poll,
            image_cache: crate::image_cache::LruImageCache::new(cx),
            cover_viewport: None,
            resize_idle: None,
            backdrop: crate::backdrop::BackdropController::with_frost(true),
            smooth_scroll: Default::default(),
            frame_stats: motion::FrameStats::new(),
            perf_hud: std::env::var_os("MONO_DEV_PERF").is_some(),
            settings_window,
            accounts_window,
            main_window,
            mini_window,
            desktop_lyrics_window,
            desktop_lyrics_view,
            desktop_lyrics_open,
            desktop_lyrics_locked,
            _touch: crate::touch::WindowsTouch::install(window, cx),
            #[cfg(windows)]
            touchpad: touchpad::PlaybackSwipe::install(window, cx),
            _subscriptions: subscriptions,
        };

        // Sync restored playback progress into the slider right away, and
        // surface any one-shot SQLite corruption recovery / fallback warning.
        cx.defer_in(window, move |this, window, cx| {
            // Launched at sign-in with `show: false`: stay silently in the tray.
            // If tray creation failed, reveal the window so the user isn't left
            // without any way to reach Mono.
            if launched_at_boot && this.tray.is_none() {
                this.show_window(window, cx);
            }
            this.sync_progress(window, cx);
            // Prewarm wgpu shaders and cosmic-text's FontSystem in the background
            // so the very first click into the now-playing page animates smoothly
            // instead of blocking the UI thread.
            this.lyrics.prewarm_stage(window, cx);
            let gpu_task = cx
                .background_executor()
                .spawn(async { crate::gpu_fx::is_available() });
            cx.spawn_in(window, async move |this, cx| {
                let ready = gpu_task.await;
                if ready {
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
            })
            .detach();
            if let Some(warning) = this.state.read(cx).take_db_startup_warning() {
                match warning {
                    mono_core::DatabaseStartupWarning::RecoveredFromCorruption { backup_path } => {
                        let backup = backup_path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| backup_path.display().to_string());
                        window.push_notification(
                            Notification::warning(
                                t!("state.db_recovered", backup = backup).into_owned(),
                            ),
                            cx,
                        );
                    }
                    mono_core::DatabaseStartupWarning::InMemoryFallback { error } => {
                        window.push_notification(
                            Notification::error(
                                t!("state.db_memory_fallback", error = error).into_owned(),
                            ),
                            cx,
                        );
                    }
                }
            }
        });

        // Dev shortcuts: `MONO_DEV_ROUTE=settings|accounts` open the standalone windows.
        if let Ok(route) = std::env::var("MONO_DEV_ROUTE") {
            match route.as_str() {
                "settings" => cx.defer_in(window, |this, _, cx| this.open_settings_window(cx)),
                "accounts" => cx.defer_in(window, |this, _, cx| this.open_accounts_window(cx)),
                _ => {}
            }
        }

        // Dev shortcut: `MONO_DEV_SUGGEST=<keyword>` (or `=` for hot searches)
        // opens the search-box dropdown on start.
        if let Ok(kw) = std::env::var("MONO_DEV_SUGGEST") {
            cx.defer_in(window, move |this, window, cx| {
                this.search
                    .update(cx, |s, cx| s.set_value(kw.clone(), window, cx));
                this.search.update(cx, |s, cx| s.focus(window, cx));
                this.search_focused(cx);
            });
        }

        // Dev shortcut: `MONO_DEV_LOGIN=1` opens the QR login dialog on start.

        if std::env::var("MONO_DEV_LOGIN").is_ok_and(|v| v == "1") {
            cx.defer_in(window, |this, window, cx| {
                let primary = this.state.read(cx).primary();
                this.open_login(primary, window, cx)
            });
        }

        if std::env::var("MONO_DEV_MINI").is_ok_and(|v| v == "1") {
            cx.defer_in(window, |this, _, cx| this.toggle_mini_player(cx));
        }

        if std::env::var("MONO_DEV_DESKTOP_LYRICS").is_ok_and(|v| v == "1") {
            cx.defer_in(window, |this, _, cx| this.toggle_desktop_lyrics(cx));
        }
        this
    }

    pub(super) fn reclaim_root_focus_if_unfocused(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.defer_in(window, |this, window, cx| {
            if window.focused(cx).is_none() {
                this.focus.focus(window, cx);
            }
        });
    }

    pub(super) fn show_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.initial_show_pending {
            self.initial_show_pending = false;
            // First reveal of a window opened with `show: false`: let GPUI's
            // `activate_window()` apply the deferred `initial_placement` before
            // the window becomes visible (avoids a `CW_USEDEFAULT` flash).
            cx.activate(true);
            window.activate_window();
        } else {
            show_window_from_tray(window, cx);
        }
        self.window_hidden.set(false);
        self.was_hidden = false;
        self.sync_progress(window, cx);
        self.sync_volume_and_hotkeys(window, cx);
        cx.notify();
    }

    fn hide_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, _| s.save_playback());
        hide_window_to_tray(window, cx);
        self.window_hidden.set(true);
        if !self.was_hidden {
            self.was_hidden = true;
            self.trim_memory_for_background(window, cx);
        }
    }

    fn toggle_window_visibility(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if is_window_hidden(window, self.window_hidden.get()) {
            self.show_window(window, cx);
        } else {
            self.hide_window(window, cx);
        }
    }

    fn trim_memory_for_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut keep = Vec::new();
        if self.is_mini_open()
            && let Some(url) = self
                .state
                .read(cx)
                .current_track()
                .and_then(|t| t.album.cover_url.clone())
        {
            let k = widgets::scale();
            keep.push(widgets::img_resource(&url, 76. * k));
        }
        self.image_cache
            .update(cx, |cache, cx| cache.trim_background(&keep, Some(window), cx));
        self.backdrop.trim_background(Some(window), cx);
        self.home_backdrop.trim_background(Some(window), cx);
        self.last_prefetched_covers = (None, None, 0, 0);
        self.state.update(cx, |s, _| s.trim_memory());
        trim_process_working_set();
    }

    pub(super) fn is_settings_open(&self) -> bool {
        self.settings_window.get().is_some()
    }

    fn is_settings_active(&self, cx: &App) -> bool {
        self.settings_window
            .get()
            .is_some_and(|handle| cx.active_window() == Some(handle))
    }

    pub(super) fn open_settings_window(&self, cx: &mut Context<Self>) {
        // Schedule onto the next foreground tick (after `dispatch_event` releases its
        // `App` borrow) so Win32 window creation/activation never re-enters `wnd_proc`
        // with `RefCell already borrowed`.
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| this.open_settings_window_now(cx));
        })
        .detach();
    }

    fn open_settings_window_now(&self, cx: &mut Context<Self>) {
        if let Some(handle) = self.settings_window.get() {
            let brought = handle.update(cx, |_, window, cx| {
                show_window_from_tray(window, cx);
            });
            if brought.is_ok() {
                return;
            }
            self.settings_window.set(None);
        }

        let state = self.state.clone();
        let image_cache = self.image_cache.clone();
        let app_weak = cx.entity().downgrade();
        let open_accounts: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            let _ = app_weak.update(cx, |this, cx| this.open_accounts_window(cx));
        });
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(820.), px(700.)), cx)),
            window_min_size: Some(size(px(640.), px(520.))),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("Mono - {}", t!("settings.title")).into()),
                ..gpui_kit::component::TitleBar::title_bar_options()
            }),
            app_owns_titlebar_drag: true,
            ..Default::default()
        };

        match gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| {
                settings::SettingsWindow::new(state, image_cache, open_accounts, window, cx)
            })
        }) {
            Ok((handle, view)) => {
                self.settings_window.set(Some(handle));
                cx.observe_release(&view, |this, _, cx| {
                    this.settings_window.set(None);
                    cx.notify();
                })
                .detach();
                cx.notify();
            }
            Err(e) => log::error!("failed to open settings window: {e}"),
        }
    }

    fn close_settings_window(&self, cx: &mut App) {
        if let Some(handle) = self.settings_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub(super) fn is_accounts_open(&self) -> bool {
        self.accounts_window.get().is_some()
    }

    pub(super) fn open_accounts_window(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| this.open_accounts_window_now(cx));
        })
        .detach();
    }

    fn open_accounts_window_now(&self, cx: &mut Context<Self>) {
        if let Some(handle) = self.accounts_window.get() {
            let brought = handle.update(cx, |_, window, cx| {
                show_window_from_tray(window, cx);
            });
            if brought.is_ok() {
                return;
            }
            self.accounts_window.set(None);
        }

        let state = self.state.clone();
        let image_cache = self.image_cache.clone();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(780.), px(540.)), cx)),
            window_min_size: Some(size(px(640.), px(440.))),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("Mono - {}", t!("accounts.title")).into()),
                ..gpui_kit::component::TitleBar::title_bar_options()
            }),
            app_owns_titlebar_drag: true,
            ..Default::default()
        };

        match gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| accounts::AccountsWindow::new(state, image_cache, window, cx))
        }) {
            Ok((handle, view)) => {
                self.accounts_window.set(Some(handle));
                cx.observe_release(&view, |this, _, cx| {
                    this.accounts_window.set(None);
                    cx.notify();
                })
                .detach();
                cx.notify();
            }
            Err(e) => log::error!("failed to open accounts window: {e}"),
        }
    }

    fn close_accounts_window(&self, cx: &mut App) {
        if let Some(handle) = self.accounts_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub(super) fn is_mini_open(&self) -> bool {
        self.mini_window.get().is_some()
    }

    pub(super) fn is_desktop_lyrics_open(&self) -> bool {
        self.desktop_lyrics_open.get()
    }

    pub(super) fn is_desktop_lyrics_locked(&self) -> bool {
        self.desktop_lyrics_locked.get()
    }

    pub(super) fn toggle_mini_player(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| this.toggle_mini_player_now(cx));
        })
        .detach();
    }

    fn toggle_mini_player_now(&self, cx: &mut Context<Self>) {
        if let Some(handle) = self.mini_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            cx.notify();
            return;
        }
        let width = px(mini::MINI_WIDTH);
        let height = px(mini::MINI_HEIGHT);
        let bounds = if let Some(display) = cx.primary_display() {
            let db = display.bounds();
            WindowBounds::Windowed(Bounds::new(
                point(db.right() - width - px(24.), db.bottom() - height - px(72.)),
                size(width, height),
            ))
        } else {
            WindowBounds::centered(None, size(width, height), cx)
        };
        let options = WindowOptions {
            window_bounds: Some(bounds),
            titlebar: None,
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            inactive_frame_interval: None,
            ..Default::default()
        };
        let state = self.state.clone();
        let image_cache = self.image_cache.clone();
        let main = cx.entity().downgrade();
        let main_window = self.main_window;
        let lyrics_open = self.desktop_lyrics_open.clone();
        let mut built = None;
        match cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| {
                mini::MiniWindow::new(
                    state,
                    image_cache,
                    main,
                    main_window,
                    lyrics_open,
                    window,
                    cx,
                )
            });
            built = Some(view.clone());
            view
        }) {
            Ok(handle) => {
                let any_handle: AnyWindowHandle = handle.into();
                self.mini_window.set(Some(any_handle));
                if let Some(view) = built {
                    cx.observe_release(&view, |this, _, cx| {
                        this.mini_window.set(None);
                        cx.notify();
                    })
                    .detach();
                }
                cx.notify();
            }
            Err(e) => log::error!("failed to open mini player window: {e}"),
        }
    }

    pub(super) fn toggle_desktop_lyrics(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| this.toggle_desktop_lyrics_now(cx));
        })
        .detach();
    }

    fn toggle_desktop_lyrics_now(&self, cx: &mut Context<Self>) {
        if let Some(handle) = self.desktop_lyrics_window.take() {
            self.desktop_lyrics_view.set(None);
            self.desktop_lyrics_open.set(false);
            self.desktop_lyrics_locked.set(false);
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            cx.notify();
            return;
        }
        let width = px(desktop_lyrics::LYRICS_BAR_WIDTH);
        let height = px(desktop_lyrics::LYRICS_BAR_HEIGHT);
        let bounds = if let Some(display) = cx.primary_display() {
            let db = display.bounds();
            WindowBounds::Windowed(Bounds::new(
                point(
                    db.left() + (db.size.width - width) / 2.0,
                    db.bottom() - height - px(72.),
                ),
                size(width, height),
            ))
        } else {
            WindowBounds::centered(None, size(width, height), cx)
        };
        let options = WindowOptions {
            window_bounds: Some(bounds),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            inactive_frame_interval: None,
            ..Default::default()
        };
        let state = self.state.clone();
        let main = cx.entity().downgrade();
        let main_window = self.main_window;
        let locked = self.desktop_lyrics_locked.clone();
        locked.set(false);
        let mut built = None;
        match cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| {
                desktop_lyrics::DesktopLyricsWindow::new(
                    state,
                    main,
                    main_window,
                    locked,
                    window,
                    cx,
                )
            });
            built = Some(view.clone());
            view
        }) {
            Ok(handle) => {
                let any_handle: AnyWindowHandle = handle.into();
                self.desktop_lyrics_window.set(Some(any_handle));
                self.desktop_lyrics_open.set(true);
                if let Some(view) = built {
                    self.desktop_lyrics_view.set(Some(view.downgrade()));
                    cx.observe_release(&view, |this, _, cx| {
                        this.desktop_lyrics_window.set(None);
                        this.desktop_lyrics_view.set(None);
                        this.desktop_lyrics_open.set(false);
                        this.desktop_lyrics_locked.set(false);
                        cx.notify();
                    })
                    .detach();
                }
                cx.notify();
            }
            Err(e) => log::error!("failed to open desktop lyrics window: {e}"),
        }
    }

    pub(super) fn on_desktop_lyrics_lock_changed(&self, locked: bool, cx: &mut Context<Self>) {
        self.desktop_lyrics_locked.set(locked);
        let msg = if locked {
            t!("desktop_lyrics.locked")
        } else {
            t!("desktop_lyrics.unlocked")
        };
        self.state
            .update(cx, |_, cx| cx.emit(AppEvent::Notify(msg.into_owned())));
        cx.notify();
    }

    pub(super) fn set_desktop_lyrics_locked(&self, locked: bool, cx: &mut Context<Self>) {
        let Some(handle) = self.desktop_lyrics_window.get() else {
            return;
        };
        let mut updated = false;
        let view = self.desktop_lyrics_view.take();
        if let Some(weak) = view {
            if let Ok(inner) = handle.update(cx, |_, window, cx| {
                weak.update(cx, |v, cx| v.set_locked(locked, window, cx))
            }) {
                updated = inner.is_ok();
            }
            if updated {
                self.desktop_lyrics_view.set(Some(weak));
            }
        }
        if updated {
            self.on_desktop_lyrics_lock_changed(locked, cx);
        }
    }

    pub(super) fn on_desktop_lyrics_bar_click(&self, cx: &mut Context<Self>) {
        if self.is_desktop_lyrics_open() && self.is_desktop_lyrics_locked() {
            self.set_desktop_lyrics_locked(false, cx);
        } else {
            self.toggle_desktop_lyrics(cx);
        }
    }

    fn close_floating_windows(&self, cx: &mut App) {
        if let Some(handle) = self.mini_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        if let Some(handle) = self.desktop_lyrics_window.take() {
            self.desktop_lyrics_view.set(None);
            self.desktop_lyrics_open.set(false);
            self.desktop_lyrics_locked.set(false);
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn quit_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, _| {
            s.stage_pending_auto_update_on_exit();
            s.prepare_for_quit();
        });
        self.force_quit.set(true);
        self.close_settings_window(cx);
        self.close_accounts_window(cx);
        self.close_floating_windows(cx);
        // Drop tray & hotkeys cleanly before quitting.
        self.hotkeys = None;
        self.tray = None;
        window.remove_window();
        cx.quit();
    }

    fn sync_progress(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.seeking {
            return;
        }
        let s = &self.state.read(cx).status;
        let ratio = if s.duration.is_zero() {
            0.0
        } else {
            (s.position.as_secs_f32() / s.duration.as_secs_f32()).clamp(0.0, 1.0)
        };
        self.progress
            .update(cx, |p, cx| p.set_value(ratio, window, cx));
    }

    fn sync_volume_and_hotkeys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (vol, hotkeys_on) = {
            let s = self.state.read(cx);
            (s.settings.volume, s.settings.global_hotkeys)
        };
        let cur_slider = self.volume.read(cx).value().end();
        if (cur_slider - vol).abs() > 0.005 {
            self.volume.update(cx, |v, cx| v.set_value(vol, window, cx));
        }
        if let Some(hk) = self.hotkeys.as_mut() {
            hk.set_enabled(hotkeys_on);
        }
    }

    fn refresh_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search = t!("search.placeholder").to_string();
        self.search
            .update(cx, |s, cx| s.set_placeholder(search, window, cx));
        let comment = t!("comments.input_placeholder").to_string();
        self.comment_input
            .update(cx, |s, cx| s.set_placeholder(comment, window, cx));
    }

    fn retranslate_tray(&mut self) {
        if let Some(tray) = self.tray.as_mut() {
            tray.retranslate();
        }
    }

    fn pump_system(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::hotkeys::HotkeyAction as H;
        use crate::media::SeekDirection;
        use crate::tray::TrayAction as T;
        use souvlaki::MediaControlEvent as E;

        // 0. Second-instance activation request
        if crate::instance::poll_activate_request() {
            self.show_window(window, cx);
        }

        // 0b. Detect minimize / close-to-tray transitions to trim background memory once,
        // and immediately re-sync UI state upon restore.
        let hidden_now = is_window_hidden(window, self.window_hidden.get());
        if hidden_now && !self.was_hidden {
            self.was_hidden = true;
            self.trim_memory_for_background(window, cx);
        } else if !hidden_now && self.was_hidden {
            self.was_hidden = false;
            self.window_hidden.set(false);
            self.sync_progress(window, cx);
            self.sync_volume_and_hotkeys(window, cx);
            cx.notify();
        }

        // 1. SMTC / OS media controls
        if let Some(media) = self.media.as_mut() {
            for event in media.drain() {
                if matches!(event, E::Raise) {
                    self.show_window(window, cx);
                    continue;
                }
                self.state.update(cx, |s, cx| match event {
                    E::Play => s.play(cx),
                    E::Pause | E::Stop => s.pause(cx),
                    E::Toggle => s.toggle_play(cx),
                    E::Next => s.next(cx),
                    E::Previous => s.previous(cx),
                    E::SetPosition(p) => s.seek(p.0, cx),
                    E::Seek(dir) | E::SeekBy(dir, _) => {
                        let step = match event {
                            E::SeekBy(_, d) => d,
                            _ => std::time::Duration::from_secs(10),
                        };
                        let pos = s.status.position;
                        let to = match dir {
                            SeekDirection::Forward => pos + step,
                            SeekDirection::Backward => pos.saturating_sub(step),
                        };
                        s.seek(to.min(s.status.duration), cx);
                    }
                    _ => {}
                });
            }
        }

        // 2. System tray icon & menu events
        let tray_actions = self.tray.as_ref().map(|t| t.drain()).unwrap_or_default();
        for action in tray_actions {
            match action {
                T::ShowWindow => self.show_window(window, cx),
                T::ToggleMiniPlayer => self.toggle_mini_player(cx),
                T::ToggleDesktopLyrics => self.toggle_desktop_lyrics(cx),
                T::ToggleDesktopLyricsLock => {
                    let next = !self.is_desktop_lyrics_locked();
                    self.set_desktop_lyrics_locked(next, cx);
                }
                T::TogglePlay => self.state.update(cx, |s, cx| s.toggle_play(cx)),
                T::Prev => self.state.update(cx, |s, cx| s.previous(cx)),
                T::Next => self.state.update(cx, |s, cx| s.next(cx)),
                T::Quit => {
                    self.quit_app(window, cx);
                    return;
                }
            }
        }

        // 3. System-wide global hotkeys
        let hk_actions = self.hotkeys.as_ref().map(|h| h.drain()).unwrap_or_default();
        for action in hk_actions {
            match action {
                H::TogglePlay => self.state.update(cx, |s, cx| s.toggle_play(cx)),
                H::PrevTrack => self.state.update(cx, |s, cx| s.previous(cx)),
                H::NextTrack => self.state.update(cx, |s, cx| s.next(cx)),
                H::VolumeUp => self.state.update(cx, |s, cx| s.adjust_volume(0.05, cx)),
                H::VolumeDown => self.state.update(cx, |s, cx| s.adjust_volume(-0.05, cx)),
                H::ToggleWindow => self.toggle_window_visibility(window, cx),
            }
        }

        // 4. Publish current state to SMTC & tray
        let (track, status, playing) = {
            let s = self.state.read(cx);
            (s.current_track().cloned(), s.status.clone(), s.is_playing())
        };
        if let Some(media) = self.media.as_mut() {
            media.sync(track.as_ref(), &status);
        }
        let lyrics_open = self.is_desktop_lyrics_open();
        let lyrics_locked = self.is_desktop_lyrics_locked();
        if let Some(tray) = self.tray.as_mut() {
            tray.sync(track.as_ref(), playing);
            tray.sync_desktop_lyrics(lyrics_open, lyrics_locked);
        }
    }

    fn render_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let route = self.state.read(cx).route.clone();
        if route != Route::Home {
            // Unmounted cards never report the pointer leaving.
            self.home_hover = None;
        }
        // A new route gets a new animation id, so every page switch (and only
        // a page switch) plays the shared transition once.
        let page_id = {
            use std::hash::{Hash as _, Hasher as _};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            route.hash(&mut h);
            ("page", h.finish() as usize)
        };
        let page = match route {
            Route::Home => self.render_home(window, cx),
            Route::Charts => self.render_charts_page(window, cx),
            Route::Search(keyword) => self.render_search(keyword, window, cx),
            Route::Playlists => self.render_library(collection::LibraryKind::Playlists, window, cx),
            Route::SavedAlbums => self.render_library(collection::LibraryKind::Albums, window, cx),
            Route::FollowedArtists => {
                self.render_library(collection::LibraryKind::Artists, window, cx)
            }
            route => self.render_track_page(route, window, cx),
        };
        div()
            .size_full()
            .child(page)
            .with_animation(
                page_id,
                Animation::new(motion::spec::PAGE.duration())
                    .with_easing(motion::spec::PAGE.easing),
                |el, t| el.opacity(motion::lerp(0.86, 1., t)),
            )
            .into_any_element()
    }
}

impl Focusable for MonoApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(windows)]
fn glass_enabled() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    if crate::win7_compat::os_version().2 < 22621
        || std::env::var("GPUI_DISABLE_DIRECT_COMPOSITION").is_ok_and(|v| v == "true" || v == "1")
    {
        return false;
    }
    let mut enabled = 0u32;
    let mut size = std::mem::size_of_val(&enabled) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut enabled).cast()),
            Some(&mut size),
        )
    };
    status.is_ok() && enabled == 1
}

#[cfg(not(windows))]
fn glass_enabled() -> bool {
    false
}

fn set_glass(window: &Window, enabled: bool) {
    window.set_background_appearance(if enabled {
        WindowBackgroundAppearance::MicaBackdrop
    } else {
        WindowBackgroundAppearance::Opaque
    });
}

/// Keep Windows DWM's light/dark backdrop tint (`DWMWA_USE_IMMERSIVE_DARK_MODE`)
/// in sync with Mono's active theme so Light Mode gets native Light Acrylic
/// instead of inheriting Dark Acrylic when Windows itself is in Dark Mode.
#[cfg(target_os = "windows")]
fn sync_dwm_dark_mode(window: &Window, dark: bool) {
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let Some(hwnd) = win32_hwnd(window) else {
        return;
    };
    let enabled: i32 = i32::from(dark);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const enabled).cast(),
            std::mem::size_of_val(&enabled) as u32,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn sync_dwm_dark_mode(_window: &Window, _dark: bool) {}

impl MonoApp {
    fn surface(&self, color: Hsla) -> Hsla {
        if self.glass {
            transparent_black()
        } else {
            color
        }
    }
}

impl Render for MonoApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_dark = cx.theme().background.l <= 0.5;
        if self.dwm_dark != Some(is_dark) {
            self.dwm_dark = Some(is_dark);
            sync_dwm_dark_mode(window, is_dark);
        }
        let viewport = (window.viewport_size(), window.scale_factor());
        if let Some(previous) = self.cover_viewport.replace(viewport)
            && previous != viewport
        {
            self.image_cache
                .update(cx, |cache, _| cache.resizing = true);
            self.resize_idle = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(140))
                    .await;
                let _ = this.update(cx, |app, cx| {
                    app.image_cache
                        .update(cx, |cache, _| cache.resizing = false);
                    cx.notify();
                });
            }));
        }
        // Dev-only frame pacing. `record()` only reads a monotonic clock, so
        // this never adds a frame or a timer of its own.
        if let Some(s) = self.frame_stats.record() {
            log::info!(
                "frame pacing: n={} avg={:.2}ms p50={:.2} p95={:.2} p99={:.2} max={:.2} >16.7ms={} >8.3ms={} >4.2ms={}",
                s.count,
                s.avg_ms,
                s.p50_ms,
                s.p95_ms,
                s.p99_ms,
                s.max_ms,
                s.over_16_7,
                s.over_8_3,
                s.over_4_2
            );
        }
        let perf_hud = if self.perf_hud {
            let s = self.frame_stats.summary();
            if s.count > 0 {
                Some(format!(
                    "avg {:.1} · p95 {:.1} · p99 {:.1} · max {:.1} ms  (n={}, slow={})",
                    s.avg_ms, s.p95_ms, s.p99_ms, s.max_ms, s.count, s.over_16_7
                ))
            } else {
                None
            }
        } else {
            None
        };

        let (show_lyrics, show_queue, current_ix) = {
            let s = self.state.read(cx);
            (
                s.show_lyrics && s.current_track().is_some(),
                s.show_queue,
                s.queue.current_index(),
            )
        };

        if show_queue
            && !self.queue_shown
            && let Some(ix) = current_ix
        {
            self.queue_list.scroll_to_reveal_item(ix);
        }
        self.queue_shown = show_queue;
        let queue_progress = self
            .queue_reveal
            .sample(f32::from(show_queue), window)
            .clamp(0., 1.);
        let queue_mounted = show_queue || self.queue_reveal.is_moving();

        // UI scale + base font size: rem-based sizes (text, components) follow theme.font_size.
        window.set_rem_size(cx.theme().font_size);
        widgets::set_device_scale(window.scale_factor());

        let current_cover = self
            .state
            .read(cx)
            .current_track()
            .and_then(|t| t.album.cover_url.clone());
        let image_cache = self.image_cache.clone();
        // Decode the now-playing page's big cover (and the next track's
        // covers) ahead of time: opening the page then shows the sharp image
        // right away instead of the small one being swapped for it mid-flight.
        // Only run when the cover pair or display scale actually changes.
        {
            let next_cover = self
                .state
                .read(cx)
                .queue
                .peek_next(true)
                .and_then(|t| t.album.cover_url.clone());
            let k = widgets::scale();
            let prefetch_key = (
                current_cover.clone(),
                next_cover.clone(),
                k.to_bits(),
                widgets::device_scale().to_bits(),
            );
            if self.last_prefetched_covers != prefetch_key {
                self.last_prefetched_covers = prefetch_key;
                let mut resources = Vec::with_capacity(4);
                for url in current_cover.iter().chain(next_cover.iter()) {
                    resources.push(widgets::img_resource(url, widgets::BAR_COVER * k));
                    resources.push(widgets::img_resource(url, lyrics::BIG_COVER * k));
                }
                image_cache.update(cx, |c, cx| {
                    for r in &resources {
                        c.prefetch(r, window, cx);
                    }
                });
            }
        }
        self.backdrop.sync(
            current_cover.as_deref(),
            lyrics::BIG_COVER,
            &image_cache,
            window,
            cx,
            |this| &mut this.backdrop,
        );
        let lyrics_progress = self
            .lyrics_reveal
            .sample(f32::from(show_lyrics), window)
            .clamp(0., 1.);
        let lyrics_moving = self.lyrics_reveal.is_moving();
        let lyrics_mounted = show_lyrics || lyrics_moving;
        let is_playing = self.state.read(cx).status.state == mono_audio::PlaybackState::Playing;
        let window_visible = !is_window_hidden(window, self.window_hidden.get());
        if lyrics_mounted && window_visible && is_playing && !motion::reduced_motion() {
            self.backdrop
                .tick_flow(window, cx, |this| &mut this.backdrop);
        } else {
            self.backdrop.pause_flow(Some(window), cx);
        }
        let flight = if lyrics_moving {
            self.render_cover_flight(lyrics_progress, window, cx)
        } else {
            None
        };
        self.flight_active = flight.is_some();
        self.lyrics_progress = lyrics_progress;
        let search_dropdown = self.render_search_dropdown(window, cx);
        v_flex_full()
            .image_cache(self.image_cache.clone())
            .id("mono-app")
            .key_context("MonoApp")
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    // Ensure clicking non-input surfaces returns focus to MonoApp so
                    // Spacebar play/pause works after leaving a text input.
                    this.reclaim_root_focus_if_unfocused(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &CloseOverlay, _, cx| {
                this.close_search_dropdown(cx);
                this.state.update(cx, |s, cx| s.close_overlay(cx))
            }))
            .on_action(cx.listener(|this, _: &TogglePlay, _, cx| {
                this.state.update(cx, |s, cx| s.toggle_play(cx))
            }))
            .on_action(
                cx.listener(|this, _: &NextTrack, _, cx| this.state.update(cx, |s, cx| s.next(cx))),
            )
            .on_action(cx.listener(|this, _: &PrevTrack, _, cx| {
                this.state.update(cx, |s, cx| s.previous(cx))
            }))
            .on_action(cx.listener(|this, _: &ToggleLyrics, _, cx| {
                this.state.update(cx, |s, cx| {
                    s.show_lyrics = !s.show_lyrics;
                    cx.notify();
                })
            }))
            .on_action(cx.listener(|this, _: &ToggleDesktopLyrics, _, cx| {
                this.on_desktop_lyrics_bar_click(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleMiniPlayer, _, cx| {
                this.toggle_mini_player(cx);
            }))
            .on_action(
                cx.listener(|this, _: &GoBack, _, cx| this.state.update(cx, |s, cx| s.go_back(cx))),
            )
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.search.update(cx, |s, cx| s.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| {
                this.open_settings_window(cx);
            }))
            .on_action(cx.listener(|this, _: &QuitApp, window, cx| {
                this.quit_app(window, cx);
            }))
            .relative()
            // Leave the shell transparent when Windows Acrylic is active so
            // native DWM blur shines directly through the title bar and sidebar
            // without double-stacking opacity.
            .bg(if self.glass {
                transparent_black()
            } else {
                cx.theme().background
            })
            .text_color(cx.theme().foreground)
            .child(self.smooth_scroll.interceptor())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .opacity(1. - lyrics_progress)
                    .child(self.render_title_bar(window, cx))
                    .child({
                        let sidebar_right = self.state.read(cx).settings.sidebar_right;
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .when(sidebar_right, |row| row.flex_row_reverse())
                            .child(self.render_sidebar(window, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .bg(cx.theme().background)
                                    .when(self.glass, |d| {
                                        let edge = cx.theme().border.opacity(0.65);
                                        d.overflow_hidden()
                                            .border_t_1()
                                            .border_color(edge)
                                            .when(sidebar_right, |d| {
                                                d.rounded_tr(widgets::sz(12.)).border_r_1()
                                            })
                                            .when(!sidebar_right, |d| {
                                                d.rounded_tl(widgets::sz(12.)).border_l_1()
                                            })
                                    })
                                    .child(self.render_content(window, cx)),
                            )
                    }), // The lyrics page sits *under* the player bar, which turns
            )
            // transparent and blends into it.
            .when(lyrics_mounted, |this| {
                this.child(self.render_lyrics(lyrics_progress, window, cx))
            })
            .child(self.render_player_bar(window, cx))
            .when(queue_mounted, |this| {
                this.child(self.render_queue(queue_progress, show_lyrics, cx))
            })
            .children(flight)
            .children(search_dropdown)
            .when_some(perf_hud, |this, text| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .p_2()
                        .bg(cx.theme().background.opacity(0.85))
                        .rounded(cx.theme().radius)
                        .text_xs()
                        .child(text),
                )
            })
    }
}

fn v_flex_full() -> Div {
    div().flex().flex_col().size_full()
}
