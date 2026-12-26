mod account_transfer;
mod accounts;
mod audio_controls;
mod charts;
mod collection;
mod comments;
mod crystal_cover;
pub(crate) mod dynamic;
mod home;
mod local_tools;
mod login;
mod lyrics;
mod lyrics_stage;
pub(crate) mod motion;
mod player_bar;
mod playlist_picker;
mod plugins;
mod queue;
mod search;
mod search_box;
mod selection;
mod settings;
mod sidebar;
mod system;
mod title_bar;
#[cfg(windows)]
mod touchpad;
mod track_properties;
mod tracks;
pub mod widgets;

use mono_core::ProviderId;
use mono_runtime::lyrics_engine;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[allow(unused_imports)]
use self::widgets::sz;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme, Icon, WindowExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;

#[cfg(target_os = "windows")]
use self::system::win32_hwnd;
use self::system::{
    SystemIntegration, glass_enabled, hide_window_to_tray, is_window_hidden, set_glass,
    show_window_from_tray, sync_dwm_dark_mode, trim_process_working_set,
};
use crate::state::{AppEvent, AppState, Route};

actions!(
    mono,
    [
        CloseOverlay,
        TogglePlay,
        NextTrack,
        PrevTrack,
        ToggleLyrics,
        GoBack,
        ToggleFullscreen,
        FocusSearch,
        OpenFiles,
        FocusSettingsSearch,
        OpenSettings,
        CloseSettings,
        CloseAccounts,
        ClosePlugins,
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
        KeyBinding::new("alt-left", GoBack, Some("MonoApp")),
        KeyBinding::new("f11", ToggleFullscreen, Some("MonoApp")),
        KeyBinding::new("ctrl-f", FocusSearch, Some("MonoApp")),
        KeyBinding::new("ctrl-o", OpenFiles, Some("MonoApp")),
        KeyBinding::new("ctrl-f", FocusSettingsSearch, Some("SettingsWindow")),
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
        KeyBinding::new("ctrl-w", ClosePlugins, Some("PluginsWindow")),
        KeyBinding::new(
            "escape",
            ClosePlugins,
            Some("PluginsWindow && !Input && !PopupMenu"),
        ),
    ]);
}

/// Lyrics overlay animation, scroll stage, and shared-element cover flight state.
pub(super) struct LyricsOverlayState {
    pub(super) scroll: lyrics::LyricsScroll,
    pub(super) reveal: motion::SpringValue,
    pub(super) bar_cover_bounds: lyrics::BarCoverCell,
    /// Visible fraction of the lyrics page this frame (drives the player bar's
    /// immersive styling).
    pub(super) progress: f32,
    pub(super) cover_bounds: lyrics::BoundsCell,
    pub(super) flight_active: bool,
}

impl LyricsOverlayState {
    fn new() -> Self {
        Self {
            scroll: lyrics::LyricsScroll::default(),
            reveal: motion::SpringValue::critically_damped(23.),
            bar_cover_bounds: Default::default(),
            progress: 0.,
            cover_bounds: Default::default(),
            flight_active: false,
        }
    }
}

/// Queue slide-over drawer list virtualization and reveal spring state.
pub(super) struct QueueDrawerState {
    /// Virtualized queue rows. The drawer slides every frame, which changes
    /// the scroll container's bounds and invalidates GPUI's cached scroll
    /// layer; without virtualization every queued track would be rebuilt and
    /// repainted on each frame of the open/close animation.
    pub(super) list: ListState,
    pub(super) reveal: motion::SpringValue,
    pub(super) shown: bool,
}

impl QueueDrawerState {
    fn new() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, sz(80.)),
            reveal: motion::SpringValue::critically_damped(30.),
            shown: false,
        }
    }
}

/// Viewport resize tracking, cover prefetch cache key, GPU recovery, and frame telemetry.
pub(super) struct PerfViewportState {
    pub(super) cover_viewport: Option<(Size<Pixels>, f32)>,
    pub(super) resize_idle: Option<Task<()>>,
    /// Last `(current_cover, next_cover, ui_scale_bits, device_scale_bits)` prefetched.
    pub(super) last_prefetched_covers: (Option<String>, Option<String>, u32, u32),
    /// Per-frame pacing telemetry (dev only, gated by `MONO_DEV_PERF=1`).
    pub(super) frame_stats: motion::FrameStats,
    #[cfg(windows)]
    pub(super) fx_device_generation: u64,
    pub(super) perf_hud: bool,
}

impl PerfViewportState {
    fn new() -> Self {
        Self {
            cover_viewport: None,
            resize_idle: None,
            last_prefetched_covers: (None, None, 0, 0),
            frame_stats: motion::FrameStats::new(),
            #[cfg(windows)]
            fx_device_generation: 0,
            perf_hud: std::env::var_os("MONO_DEV_PERF").is_some(),
        }
    }
}

struct FrameRenderState {
    show_lyrics: bool,
    lyrics_progress: f32,
    lyrics_moving: bool,
    lyrics_mounted: bool,
    queue_progress: f32,
    queue_mounted: bool,
    flight: Option<AnyElement>,
    perf_hud: Option<String>,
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
    /// Files from another application are being dragged over the window.
    file_drag: bool,
    /// User is dragging the progress slider; don't overwrite it from playback.
    seeking: bool,
    home_scroll: ScrollHandle,
    charts_list: charts::ChartsListState,
    /// Home element under the pointer (drives its hover spring).
    home_hover: Option<SharedString>,
    /// Ambient backdrop of each platform's home hero, tinted by today's lead
    /// cover.
    home_backdrops: BTreeMap<ProviderId, crate::backdrop::BackdropController>,
    track_list: tracks::TrackListState,
    library_grid: Option<collection::LibraryGrid>,
    search_list: search::SearchListState,
    search_box: search_box::SearchBox,
    lyrics_overlay: LyricsOverlayState,
    queue_drawer: QueueDrawerState,
    comments_scroll: ScrollHandle,
    play_button_spring: motion::SpringValue,
    play_glyph_spring: motion::SpringValue,
    system: SystemIntegration,
    /// Bounded cover-art cache shared by every `img()` in the window.
    image_cache: Entity<crate::image_cache::LruImageCache>,
    perf: PerfViewportState,
    /// Cover-derived color-blended ambient backdrop for the now-playing page.
    backdrop: crate::backdrop::BackdropController,
    smooth_scroll: crate::smooth_scroll::SmoothScroll,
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
        let (search, comment_input, progress, volume) =
            Self::init_sliders_and_inputs(&state, window, cx);
        let (system, launched_at_boot) = Self::init_system_integrations(&state, window, cx);
        let subscriptions = Self::init_subscriptions(
            &state,
            &search,
            &comment_input,
            &progress,
            &volume,
            window,
            cx,
        );

        let glass = glass_enabled();
        if glass {
            set_glass(window, true);
        }

        let this = Self {
            glass,
            dwm_dark: None,
            state,
            focus: cx.focus_handle(),
            search,
            comment_input,
            progress,
            volume,
            file_drag: false,
            seeking: false,
            home_scroll: ScrollHandle::new(),
            charts_list: charts::ChartsListState::default(),
            home_hover: None,
            home_backdrops: BTreeMap::new(),
            track_list: tracks::TrackListState::default(),
            library_grid: None,
            search_list: search::SearchListState::default(),
            search_box: Default::default(),
            lyrics_overlay: LyricsOverlayState::new(),
            queue_drawer: QueueDrawerState::new(),
            comments_scroll: ScrollHandle::new(),
            play_button_spring: motion::SpringValue::critically_damped(39.),
            play_glyph_spring: motion::SpringValue::critically_damped(62.),
            system,
            image_cache: crate::image_cache::LruImageCache::new(cx),
            perf: PerfViewportState::new(),
            backdrop: crate::backdrop::BackdropController::with_frost(true),
            smooth_scroll: Default::default(),
            _subscriptions: subscriptions,
        };

        Self::schedule_startup_tasks(launched_at_boot, window, cx);
        this
    }

    fn init_sliders_and_inputs(
        state: &Entity<AppState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (
        Entity<InputState>,
        Entity<InputState>,
        Entity<SliderState>,
        Entity<SliderState>,
    ) {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("search.placeholder")));
        let comment_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("comments.input_placeholder")));
        let progress = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.001));
        let volume_value = state.read(cx).settings.volume;
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(1.)
                .step(0.01)
                .default_value(volume_value)
        });
        (search, comment_input, progress, volume)
    }

    fn init_system_integrations(
        state: &Entity<AppState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (SystemIntegration, bool) {
        let launched_at_boot = crate::autostart::launched_at_boot();
        let tray = crate::tray::TrayController::new();
        let has_tray = tray.is_some();
        let start_hidden = launched_at_boot && has_tray;

        let force_quit = Rc::new(Cell::new(false));
        let window_hidden = Rc::new(Cell::new(start_hidden));
        let settings_window = Rc::new(Cell::new(None::<AnyWindowHandle>));
        let accounts_window = Rc::new(Cell::new(None::<AnyWindowHandle>));
        let plugins_window = Rc::new(Cell::new(None::<AnyWindowHandle>));

        // Intercept window close (X button / Alt+F4): persist playback state and
        // hide to the system tray when `close_to_tray` is enabled.
        {
            let state_close = state.clone();
            let force_quit_close = force_quit.clone();
            let hidden_close = window_hidden.clone();
            let settings_close = settings_window.clone();
            let accounts_close = accounts_window.clone();
            let plugins_close = plugins_window.clone();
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
                for slot in [&settings_close, &accounts_close, &plugins_close] {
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

        let system = SystemIntegration {
            media: crate::media::MediaKeys::new(window),
            tray,
            hotkeys: crate::hotkeys::GlobalHotkeys::new(),
            _touch: crate::touch::WindowsTouch::install(window, cx),
            #[cfg(windows)]
            touchpad: touchpad::PlaybackSwipe::install(window, cx),
            force_quit,
            window_hidden,
            was_hidden: start_hidden,
            initial_show_pending: launched_at_boot,
            settings_window,
            accounts_window,
            plugins_window,
            _system_poll: system_poll,
        };
        (system, launched_at_boot)
    }

    fn init_subscriptions(
        state: &Entity<AppState>,
        search: &Entity<InputState>,
        comment_input: &Entity<InputState>,
        progress: &Entity<SliderState>,
        volume: &Entity<SliderState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        vec![
            // Back in the foreground: pick up library changes made in other
            // clients (likes, collected playlists / albums …).
            cx.observe_window_activation(window, |this, window, cx| {
                #[cfg(windows)]
                if let Some(pad) = &this.system.touchpad {
                    pad.activate(window.is_window_active(), cx);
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
            cx.observe_in(state, window, |this, _, window, cx| {
                this.sync_volume_and_hotkeys(window, cx);
                if is_window_hidden(window, this.system.window_hidden.get()) {
                    return;
                }
                this.sync_progress(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(state, window, |this, _, event: &AppEvent, window, cx| {
                this.handle_app_event(event, window, cx);
            }),
            cx.subscribe_in(
                search,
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
                comment_input,
                window,
                |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.submit_comment(input.clone(), window, cx);
                    }
                    InputEvent::Blur => this.reclaim_root_focus_if_unfocused(window, cx),
                    _ => {}
                },
            ),
            cx.subscribe(progress, |this, _, event: &SliderEvent, cx| match event {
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
            cx.subscribe(volume, |this, _, event: &SliderEvent, cx| {
                let (SliderEvent::Change(v) | SliderEvent::Release(v)) = event;
                let v = v.end();
                this.state.update(cx, |s, cx| s.set_volume(v, cx));
            }),
        ]
    }

    fn handle_app_event(&mut self, event: &AppEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            AppEvent::Notify(msg) => {
                if !self.is_settings_active(cx) {
                    window.push_notification(Notification::new().message(msg.clone()), cx);
                }
            }
            AppEvent::Error(msg) => {
                if !self.is_settings_active(cx) {
                    window.push_notification(Notification::error(msg.clone()), cx);
                }
            }
            AppEvent::Navigated => {
                self.home_scroll.set_offset(point(sz(0.), sz(0.)));
                self.track_list.invalidate();
            }
            AppEvent::LanguageChanged => {
                self.refresh_placeholders(window, cx);
                self.retranslate_tray();
                cx.notify();
            }
            AppEvent::QuitForUpdate => {
                self.quit_app(window, cx);
            }
            AppEvent::SessionExpired(id) => {
                let id = *id;
                let state = self.state.clone();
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
        }
    }

    fn schedule_startup_tasks(launched_at_boot: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Sync restored playback progress into the slider right away, and
        // surface any one-shot SQLite corruption recovery / fallback warning.
        cx.defer_in(window, move |this, window, cx| {
            // Launched at sign-in with `show: false`: stay silently in the tray.
            // If tray creation failed, reveal the window so the user isn't left
            // without any way to reach Mono.
            if launched_at_boot && this.system.tray.is_none() {
                this.show_window(window, cx);
            }
            this.sync_progress(window, cx);
            this.sync_volume_and_hotkeys(window, cx);
            // Prewarm wgpu shaders and cosmic-text's FontSystem in the background
            // so the very first click into the now-playing page animates smoothly
            // instead of blocking the UI thread.
            this.lyrics_overlay.scroll.prewarm_stage(window, cx);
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

        // First launch: become the default player. Not while starting quietly
        // in the tray, where nobody would see what is left to confirm.
        if !launched_at_boot {
            cx.defer_in(window, |this, window, cx| {
                let ready = this.state.update(cx, |s, cx| s.init_file_types(cx));
                cx.spawn_in(window, async move |this, cx| {
                    if ready.await {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.ask_to_confirm_default_player(window, cx);
                        });
                    }
                })
                .detach();
            });
        }

        // Dev shortcuts: `MONO_DEV_ROUTE=settings|accounts|plugins` open the standalone windows.
        if let Ok(route) = std::env::var("MONO_DEV_ROUTE") {
            match route.as_str() {
                "settings" => cx.defer_in(window, |this, _, cx| this.open_settings_window(cx)),
                "accounts" => cx.defer_in(window, |this, _, cx| this.open_accounts_window(cx)),
                "plugins" => cx.defer_in(window, |this, _, cx| this.open_plugins_window(cx)),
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
    }

    fn ask_to_confirm_default_player(&self, window: &mut Window, cx: &mut Context<Self>) {
        let formats = settings::format_list(&self.state.read(cx).not_default_for);
        window.push_notification(
            Notification::info(
                t!("settings.default_player_locked", formats = formats).into_owned(),
            )
            .title(t!("settings.default_player_confirm").into_owned())
            .autohide(false)
            .action(|_, _, cx| {
                use gpui_kit::component::button::{Button, ButtonVariants as _};
                let note = cx.entity();
                Button::new("confirm-default-player")
                    .primary()
                    .label(t!("settings.set_default_app"))
                    .on_click(move |_, window, cx| {
                        note.update(cx, |n, cx| n.dismiss(window, cx));
                        cx.open_url(crate::file_open::DEFAULT_APPS_URL);
                    })
            }),
            cx,
        );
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
        if self.system.initial_show_pending {
            self.system.initial_show_pending = false;
            // First reveal of a window opened with `show: false`: let GPUI's
            // `activate_window()` apply the deferred `initial_placement` before
            // the window becomes visible (avoids a `CW_USEDEFAULT` flash).
            cx.activate(true);
            window.activate_window();
        } else {
            show_window_from_tray(window, cx);
        }
        self.system.window_hidden.set(false);
        self.system.was_hidden = false;
        self.sync_progress(window, cx);
        self.sync_volume_and_hotkeys(window, cx);
        cx.notify();
    }

    fn hide_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, _| s.save_playback());
        hide_window_to_tray(window, cx);
        self.system.window_hidden.set(true);
        if !self.system.was_hidden {
            self.system.was_hidden = true;
            self.trim_memory_for_background(window, cx);
        }
    }

    fn toggle_window_visibility(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if is_window_hidden(window, self.system.window_hidden.get()) {
            self.show_window(window, cx);
        } else {
            self.hide_window(window, cx);
        }
    }

    fn trim_memory_for_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.image_cache
            .update(cx, |cache, cx| cache.trim_background(&[], Some(window), cx));
        self.backdrop.trim_background(Some(window), cx);
        for backdrop in self.home_backdrops.values_mut() {
            backdrop.trim_background(Some(window), cx);
        }
        self.perf.last_prefetched_covers = (None, None, 0, 0);
        self.state.update(cx, |s, _| s.trim_memory());
        trim_process_working_set();
    }

    pub(super) fn is_settings_open(&self) -> bool {
        self.system.settings_window.get().is_some()
    }

    fn is_settings_active(&self, cx: &App) -> bool {
        self.system
            .settings_window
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
        if let Some(handle) = self.system.settings_window.get() {
            let brought = handle.update(cx, |_, window, cx| {
                show_window_from_tray(window, cx);
            });
            if brought.is_ok() {
                return;
            }
            self.system.settings_window.set(None);
        }

        let state = self.state.clone();
        let image_cache = self.image_cache.clone();
        let app_weak = cx.entity().downgrade();
        let open_accounts: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            let _ = app_weak.update(cx, |this, cx| this.open_accounts_window(cx));
        });
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1020.), px(740.)), cx)),
            window_min_size: Some(size(px(760.), px(560.))),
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
                self.system.settings_window.set(Some(handle));
                cx.observe_release(&view, |this, _, cx| {
                    this.system.settings_window.set(None);
                    cx.notify();
                })
                .detach();
                cx.notify();
            }
            Err(e) => log::error!("failed to open settings window: {e}"),
        }
    }

    fn close_settings_window(&self, cx: &mut App) {
        if let Some(handle) = self.system.settings_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub(super) fn is_accounts_open(&self) -> bool {
        self.system.accounts_window.get().is_some()
    }

    pub(super) fn open_accounts_window(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| this.open_accounts_window_now(cx));
        })
        .detach();
    }

    fn open_accounts_window_now(&self, cx: &mut Context<Self>) {
        if let Some(handle) = self.system.accounts_window.get() {
            let brought = handle.update(cx, |_, window, cx| {
                show_window_from_tray(window, cx);
            });
            if brought.is_ok() {
                return;
            }
            self.system.accounts_window.set(None);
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
                self.system.accounts_window.set(Some(handle));
                cx.observe_release(&view, |this, _, cx| {
                    this.system.accounts_window.set(None);
                    cx.notify();
                })
                .detach();
                cx.notify();
            }
            Err(e) => log::error!("failed to open accounts window: {e}"),
        }
    }

    fn close_accounts_window(&self, cx: &mut App) {
        if let Some(handle) = self.system.accounts_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub(super) fn is_plugins_open(&self) -> bool {
        self.system.plugins_window.get().is_some()
    }

    pub(super) fn open_plugins_window(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| this.open_plugins_window_now(cx));
        })
        .detach();
    }

    fn open_plugins_window_now(&self, cx: &mut Context<Self>) {
        if let Some(handle) = self.system.plugins_window.get() {
            let brought = handle.update(cx, |_, window, cx| {
                show_window_from_tray(window, cx);
            });
            if brought.is_ok() {
                return;
            }
            self.system.plugins_window.set(None);
        }

        let state = self.state.clone();
        let image_cache = self.image_cache.clone();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(780.), px(540.)), cx)),
            window_min_size: Some(size(px(640.), px(440.))),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("Mono - {}", t!("plugins.title")).into()),
                ..gpui_kit::component::TitleBar::title_bar_options()
            }),
            app_owns_titlebar_drag: true,
            ..Default::default()
        };

        match gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| plugins::PluginsWindow::new(state, image_cache, window, cx))
        }) {
            Ok((handle, view)) => {
                self.system.plugins_window.set(Some(handle));
                cx.observe_release(&view, |this, _, cx| {
                    this.system.plugins_window.set(None);
                    cx.notify();
                })
                .detach();
                cx.notify();
            }
            Err(e) => log::error!("failed to open plugins window: {e}"),
        }
    }

    fn close_plugins_window(&self, cx: &mut App) {
        if let Some(handle) = self.system.plugins_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn quit_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, _| {
            s.stage_pending_auto_update_on_exit();
            s.prepare_for_quit();
        });
        self.system.force_quit.set(true);
        self.close_settings_window(cx);
        self.close_accounts_window(cx);
        self.close_plugins_window(cx);
        // Drop tray & hotkeys cleanly before quitting.
        self.system.hotkeys = None;
        self.system.tray = None;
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
        let vol = self.state.read(cx).settings.volume;
        let cur_slider = self.volume.read(cx).value().end();
        if (cur_slider - vol).abs() > 0.005 {
            self.volume.update(cx, |v, cx| v.set_value(vol, window, cx));
        }
        if let Some(hk) = self.system.hotkeys.as_mut() {
            let s = self.state.read(cx);
            if s.hotkeys_suspended {
                hk.apply(None);
                return;
            }
            hk.apply(
                s.settings
                    .global_hotkeys
                    .then_some(&s.settings.hotkey_bindings),
            );
            if s.hotkeys_failed != hk.failed() {
                let failed = hk.failed().to_vec();
                self.state.update(cx, |s, cx| {
                    s.hotkeys_failed = failed;
                    cx.notify();
                });
            }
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
        if let Some(tray) = self.system.tray.as_mut() {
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
        let hidden_now = is_window_hidden(window, self.system.window_hidden.get());
        if hidden_now && !self.system.was_hidden {
            self.system.was_hidden = true;
            self.trim_memory_for_background(window, cx);
        } else if !hidden_now && self.system.was_hidden {
            self.system.was_hidden = false;
            self.system.window_hidden.set(false);
            self.sync_progress(window, cx);
            self.sync_volume_and_hotkeys(window, cx);
            cx.notify();
        }

        // 1. SMTC / OS media controls
        if let Some(media) = self.system.media.as_mut() {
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
        let tray_actions = self
            .system
            .tray
            .as_ref()
            .map(|t| t.drain())
            .unwrap_or_default();
        for action in tray_actions {
            match action {
                T::ShowWindow => self.show_window(window, cx),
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
        let hk_actions = self
            .system
            .hotkeys
            .as_ref()
            .map(|h| h.drain())
            .unwrap_or_default();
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
        if let Some(media) = self.system.media.as_mut() {
            media.sync(track.as_ref(), &status);
        }
        if let Some(tray) = self.system.tray.as_mut() {
            tray.sync(track.as_ref(), playing);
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

    fn drop_files(&mut self, files: &ExternalPaths, _: &mut Window, cx: &mut Context<Self>) {
        self.file_drag = false;
        let paths = files.paths().to_vec();
        self.state.update(cx, |s, cx| s.open_files(paths, cx));
        cx.notify();
    }

    /// Covers the whole window while files are dragged over it, so they can be
    /// dropped anywhere, including on surfaces that block the pointer.
    fn render_drop_target(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("file-drop")
            .absolute()
            .inset_0()
            .occlude()
            .on_drop(cx.listener(Self::drop_files))
            .p(sz(16.))
            .bg(theme.background.opacity(0.82))
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .rounded(sz(12.))
                    .border_2()
                    .border_dashed()
                    .border_color(theme.primary)
                    .text_color(theme.foreground)
                    .child(
                        Icon::new(widgets::lucide("list-music"))
                            .size(sz(40.))
                            .text_color(theme.primary),
                    )
                    .child(div().text_lg().child(t!("tracks.drop_to_play")))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(t!("tracks.drop_hint")),
                    ),
            )
    }

    fn surface(&self, color: Hsla) -> Hsla {
        if self.glass {
            transparent_black()
        } else {
            color
        }
    }

    fn sync_frame_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FrameRenderState {
        #[cfg(windows)]
        {
            let generation = gpui_windows::gpu_device_generation();
            if self.perf.fx_device_generation != generation {
                self.perf.fx_device_generation = generation;
                crate::gpu_fx::set_device_generation(generation);
                let gpu_task = cx
                    .background_executor()
                    .spawn(async { crate::gpu_fx::is_available() });
                cx.spawn_in(window, async move |this, cx| {
                    gpu_task.await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }
        let is_dark = cx.theme().background.l <= 0.5;
        if self.dwm_dark != Some(is_dark) {
            self.dwm_dark = Some(is_dark);
            sync_dwm_dark_mode(window, is_dark);
        }
        let viewport = (window.viewport_size(), window.scale_factor());
        if let Some(previous) = self.perf.cover_viewport.replace(viewport)
            && previous != viewport
        {
            self.image_cache
                .update(cx, |cache, _| cache.resizing = true);
            self.perf.resize_idle = Some(cx.spawn(async move |this, cx| {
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
        if self.perf.perf_hud
            && let Some(s) = self.perf.frame_stats.record()
        {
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
        let perf_hud = if self.perf.perf_hud {
            let s = self.perf.frame_stats.summary();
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
            && !self.queue_drawer.shown
            && let Some(ix) = current_ix
        {
            self.queue_drawer.list.scroll_to_reveal_item(ix);
        }
        self.queue_drawer.shown = show_queue;
        let queue_progress = self
            .queue_drawer
            .reveal
            .sample(f32::from(show_queue), window)
            .clamp(0., 1.);
        let queue_mounted = show_queue || self.queue_drawer.reveal.is_moving();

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
            if self.perf.last_prefetched_covers != prefetch_key {
                self.perf.last_prefetched_covers = prefetch_key;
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
            .lyrics_overlay
            .reveal
            .sample(f32::from(show_lyrics), window)
            .clamp(0., 1.);
        let lyrics_moving = self.lyrics_overlay.reveal.is_moving();
        let lyrics_mounted = show_lyrics || lyrics_moving;
        let is_playing = self.state.read(cx).status.state == mono_audio::PlaybackState::Playing;
        let window_visible = !is_window_hidden(window, self.system.window_hidden.get());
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
        self.lyrics_overlay.flight_active = flight.is_some();
        self.lyrics_overlay.progress = lyrics_progress;

        FrameRenderState {
            show_lyrics,
            lyrics_progress,
            lyrics_moving,
            lyrics_mounted,
            queue_progress,
            queue_mounted,
            flight,
            perf_hud,
        }
    }

    fn render_main_shell(
        &mut self,
        lyrics_progress: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let sidebar_right = self.state.read(cx).settings.sidebar_right;
        div()
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h_0()
            .opacity(1. - lyrics_progress)
            .child(self.render_title_bar(window, cx))
            .child(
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
                    ),
            )
    }

    fn render_overlays(
        &mut self,
        root: Stateful<Div>,
        frame: FrameRenderState,
        search_dropdown: Option<AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        root.when(frame.lyrics_mounted, |this| {
            this.child(self.render_lyrics(frame.lyrics_progress, window, cx))
        })
        .child(self.render_player_bar(window, cx))
        .when(frame.queue_mounted, |this| {
            this.child(self.render_queue(frame.queue_progress, frame.show_lyrics, cx))
        })
        .children(frame.flight)
        .children(search_dropdown)
        .when(self.file_drag, |this| {
            this.child(self.render_drop_target(cx))
        })
        .when_some(frame.perf_hud, |this, text| {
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

impl Focusable for MonoApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MonoApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = self.sync_frame_state(window, cx);
        let search_dropdown = self.render_search_dropdown(window, cx);
        // GPUI drops the drag when it leaves the window or ends.
        self.file_drag &= cx.has_active_drag();
        let root = v_flex_full()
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
            .on_action(
                cx.listener(|this, _: &GoBack, _, cx| this.state.update(cx, |s, cx| s.go_back(cx))),
            )
            .on_action(cx.listener(|_, _: &ToggleFullscreen, window, _| {
                window.toggle_fullscreen();
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.search.update(cx, |s, cx| s.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenFiles, _, cx| {
                local_tools::open_files(this.state.clone(), cx);
            }))
            .on_drag_move(
                cx.listener(|this, _: &DragMoveEvent<ExternalPaths>, _, cx| {
                    if !this.file_drag {
                        this.file_drag = true;
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(Self::drop_files))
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
            // Once the opaque lyrics page covers the shell, skip its entire subtree.
            .when(!frame.show_lyrics || frame.lyrics_moving, |root| {
                root.child(self.render_main_shell(frame.lyrics_progress, window, cx))
            })
            .when(frame.show_lyrics && !frame.lyrics_moving, |root| {
                root.child(div().flex_1().min_h_0())
            });

        self.render_overlays(root, frame, search_dropdown, window, cx)
    }
}

fn v_flex_full() -> Div {
    div().flex().flex_col().size_full()
}
