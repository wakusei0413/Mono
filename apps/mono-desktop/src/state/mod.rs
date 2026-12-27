//! Desktop lifecycle and event delivery only.
mod file_types;
mod updater;
use gpui_kit::*;
pub use mono_runtime::state::*;
use std::time::Duration;
pub struct AppState {
    model: mono_runtime::state::AppState,
    pub update: crate::updater::UpdateState,
    _io_wakeup: Task<()>,
    /// Global hotkeys are released while the settings window records a new one,
    /// otherwise the system would swallow the combinations Mono already owns.
    pub hotkeys_suspended: bool,
    /// Formats that still open in another app although Mono should be the default.
    pub not_default_for: Vec<&'static str>,
    /// Actions whose global hotkey could not be registered.
    pub hotkeys_failed: Vec<crate::hotkeys::HotkeyAction>,
    _ticker: Task<()>,
    _update_checker: Task<()>,
}
impl std::ops::Deref for AppState {
    type Target = mono_runtime::state::AppState;
    fn deref(&self) -> &Self::Target {
        &self.model
    }
}
impl std::ops::DerefMut for AppState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.model
    }
}
impl EventEmitter<AppEvent> for AppState {}
impl AppState {
    pub fn reveal_in_file_manager(path: &std::path::Path) {
        #[cfg(target_os = "windows")]
        {
            let arg = format!("/select,{}", path.display());
            let _ = std::process::Command::new("explorer").arg(arg).spawn();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open")
                .arg("-R")
                .arg(path)
                .spawn();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let target = path.parent().unwrap_or(path);
            let _ = std::process::Command::new("xdg-open").arg(target).spawn();
        }
    }
    pub fn new(cx: &mut Context<Self>) -> Self {
        let incoming = crate::CONTROL.with_borrow(|host| host.as_ref()?.handoff.take());
        let mut events = Events::default();
        let mut model = mono_runtime::state::AppState::new(&mut events, incoming);
        let io_notify = Arc::new(tokio::sync::Notify::new());
        {
            let notify = io_notify.clone();
            model.set_io_waker(move || notify.notify_one());
        }
        model.open_from_shell(crate::file_open::launch_paths(), &mut events);
        // Security software can hold a Run-key write until its prompt is answered
        // (30+ s), so never wait for it on the UI thread.
        let auto_start = model.settings.auto_start;
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = crate::autostart::sync(auto_start) {
                    log::warn!("autostart: {e}");
                }
            })
            .detach();
        crate::theme::set_ui_scale(model.settings.ui_scale * UI_BASE);
        crate::theme::apply(&model.settings.theme, None, cx);
        Self::flush(events, cx);
        let io_wakeup = cx.spawn(async move |this, cx| {
            loop {
                io_notify.notified().await;
                if this
                    .update(cx, |this, cx| {
                        let mut events = Events::default();
                        this.model.pump(None, &mut events);
                        Self::flush(events, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        let mut events = Events::default();
                        let request = crate::CONTROL
                            .with_borrow(|host| host.as_ref()?.requests.try_recv().ok());
                        this.model.pump(request, &mut events);
                        Self::flush(events, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let update = crate::updater::UpdateState::detect();
        let update_checker = cx.spawn(async move |this, cx| {
            // Skip automatic background checks in debug builds unless opted in
            // (manual "Check for Updates" still works everywhere).
            let disabled = std::env::var("MONO_NO_UPDATE_CHECK").is_ok_and(|v| v == "1")
                || (cfg!(debug_assertions)
                    && !std::env::var("MONO_DEV_AUTO_UPDATE").is_ok_and(|v| v == "1"));
            if disabled {
                return;
            }
            cx.background_executor().timer(Duration::from_secs(8)).await;
            loop {
                let ok = this.update(cx, |this, cx| {
                    if this.settings.auto_check_updates
                        && matches!(
                            this.update.status,
                            crate::updater::UpdateStatus::Idle
                                | crate::updater::UpdateStatus::UpToDate
                                | crate::updater::UpdateStatus::Error(_)
                        )
                    {
                        this.check_for_updates(false, cx);
                    }
                });
                if ok.is_err() {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(6 * 60 * 60))
                    .await;
            }
        });

        Self {
            model,
            update,
            _io_wakeup: io_wakeup,
            hotkeys_suspended: false,
            hotkeys_failed: Vec::new(),
            not_default_for: Vec::new(),
            _ticker: ticker,
            _update_checker: update_checker,
        }
    }
    fn flush(events: Events, cx: &mut Context<Self>) {
        for event in events.messages {
            cx.emit(event);
        }
        if events.changed {
            cx.notify();
        }
    }
    pub fn set_ui_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        self.settings.ui_scale = scale.clamp(0.8, 1.6);
        crate::theme::set_ui_scale(self.settings.ui_scale * UI_BASE);
        crate::theme::apply(&self.settings.theme, None, cx);
        self.save_settings();
        cx.notify();
    }

    pub fn set_theme_mode(
        &mut self,
        mode: crate::theme::AppearanceMode,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.settings.theme.mode != mode {
            self.settings.theme.mode = mode;
            crate::theme::apply(&self.settings.theme, window, cx);
            self.save_settings();
            cx.notify();
        }
    }

    pub fn update_theme_field(
        &mut self,
        persist: bool,
        edit: impl FnOnce(&mut crate::theme::MonoTheme),
        cx: &mut Context<Self>,
    ) {
        edit(&mut self.settings.theme);
        crate::theme::apply(&self.settings.theme, None, cx);
        if persist {
            self.save_settings();
        }
        cx.notify();
    }
}
use mono_audio::OutputMode;
use mono_core::*;
use std::{path::PathBuf, sync::Arc};
impl AppState {
    pub fn install_extension(&self, path: PathBuf, cx: &mut Context<Self>) {
        let mut events = Events::default();
        self.model.install_extension(path, &mut events);
        Self::flush(events, cx);
    }
    pub fn mount_library(&self, path: PathBuf, cx: &mut Context<Self>) {
        let mut events = Events::default();
        self.model.mount_library(path, &mut events);
        Self::flush(events, cx);
    }

    pub fn create_hybrid_playlist(
        &mut self,
        name: String,
        initial_track: Option<Track>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut events = Events::default();
        let result = self
            .model
            .create_hybrid_playlist(name, initial_track, &mut events);
        Self::flush(events, cx);
        result
    }

    pub fn add_track_to_hybrid_playlist(
        &mut self,
        playlist_id: String,
        track: Track,
        cx: &mut Context<Self>,
    ) {
        let mut events = Events::default();
        self.model
            .add_track_to_hybrid_playlist(playlist_id, track, &mut events);
        Self::flush(events, cx);
    }
    pub fn remove_track_from_hybrid_playlist(
        &mut self,
        playlist_id: String,
        key: TrackKey,
        cx: &mut Context<Self>,
    ) {
        let mut events = Events::default();
        self.model
            .remove_track_from_hybrid_playlist(playlist_id, key, &mut events);
        Self::flush(events, cx);
    }
    pub fn create_playlist(
        &mut self,
        pid: ProviderId,
        name: String,
        initial_track: Option<Track>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut events = Events::default();
        let result = self
            .model
            .create_playlist(pid, name, initial_track, &mut events);
        Self::flush(events, cx);
        result
    }
    pub fn add_track_to_playlist(
        &mut self,
        pid: ProviderId,
        playlist_id: String,
        track: Track,
        cx: &mut Context<Self>,
    ) {
        let mut events = Events::default();
        self.model
            .add_track_to_playlist(pid, playlist_id, track, &mut events);
        Self::flush(events, cx);
    }
    pub fn remove_track_from_playlist(
        &mut self,
        pid: ProviderId,
        playlist_id: String,
        track_id: String,
        cx: &mut Context<Self>,
    ) {
        let mut events = Events::default();
        self.model
            .remove_track_from_playlist(pid, playlist_id, track_id, &mut events);
        Self::flush(events, cx);
    }

    pub fn load_search_from(
        &mut self,
        pid: ProviderId,
        keyword: String,
        kind: SearchKind,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let mut events = Events::default();
        self.model
            .load_search_from(pid, keyword, kind, force, &mut events);
        Self::flush(events, cx);
    }

    pub fn set_language(&mut self, language: crate::i18n::Language, cx: &mut Context<Self>) {
        let mut events = Events::default();
        self.model.set_language(language, &mut events);
        gpui_kit::component::set_locale(self.settings.language.tag());
        Self::flush(events, cx);
    }
}

// Adapt synchronous runtime calls to GPUI notifications without duplicating business rules.
macro_rules! forward {
    ($($name:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)?;)*) => {
        impl AppState {$(
            pub fn $name(&mut self, $($arg: $ty,)* cx:&mut Context<Self>) $(-> $ret)? {
                let mut events = Events::default();
                let result = self.model.$name($($arg,)* &mut events);
                Self::flush(events,cx);
                result
            }
        )*}
    };
}
forward! {
    install_plugin(new: plugins::Candidate);
    set_plugin_enabled(id: &str, enabled: bool);
    remove_plugin(id: &str, with_data: bool);
    restore_plugin(id: &str);
    import_lx_source(from: String);
    set_lx_source_enabled(id: &str, enabled: bool);
    remove_lx_source(id: &str);
    verify_login(id: ProviderId, client: Arc<dyn MusicProvider>, expected: Option<String>);
    select_chart_provider(pid: ProviderId);
    select_chart(pid: ProviderId, chart_id: String);
    refresh_active_chart();
    load_charts(pid: ProviderId, force: bool);
    play_chart(pid: ProviderId, id: &str, index: usize);
    shuffle_chart(pid: ProviderId, id: &str);
    load_more_comments();
    toggle_comment_like(comment_id: &str);
    post_comment(content: String) -> bool;
    position_sidebar(right: bool);
    remove_extension(name: &str);
    import_audio(root: PathBuf, address: Option<String>);
    toggle_collect(route: &Route, page: &TrackPage);
    rename_hybrid_playlist(id: String, new_name: String);
    delete_hybrid_playlist(id: String);
    on_window_activated();
    set_playlist_tab(tab: PlaylistTab);
    set_library_source(source: Option<ProviderId>);
    toggle_like(track: &Track);
    save_smart_playlist(name: &str, query: &str) -> bool;
    import_local_playlist(path: PathBuf);
    edit_local_tags(ids: Vec<String>, patch: mono_provider_local::TagPatch) -> bool;
    export_local_playlist(id: String, path: PathBuf);
    add_local_folders(folders: Vec<PathBuf>);
    remove_local_folder(folder: PathBuf);
    scan_local_loudness();
    rescan_local();
    open_files(paths: Vec<PathBuf>);
    rename_local_playlist(id: String, new_name: String) -> Result<()>;
    delete_local_playlist(id: String);
    adjust_lyric_offset(delta_ms: i64);
    reset_lyric_offset();
    toggle_lyric_translation();
    toggle_lyric_romaji();
    load_more_home();
    switch_feed(route: Route);
    navigate(route: Route);
    go_back();
    refresh();
    clear_recent();
    load_more_artist_tracks(pid: ProviderId, id: String);
    set_artist_tab(tab: ArtistTab);
    toggle_comments();
    set_now_tab(tab: NowTab);
    set_comment_view(view: CommentView);
    toggle_queue();
    close_overlay();
    adjust_volume(delta: f32);
    play_route_when_ready(route: Route);
    play_list(tracks: &[Track], start: usize);
    start_similar_radio(track: Track);
    set_autoplay(on: bool);
    play_shuffled(tracks: &[Track]);
    play_queue_index(index: usize);
    play_next(track: Track);
    remove_from_queue(index: usize);
    move_in_queue(from: usize, to: usize);
    clear_queue();
    next();
    previous();
    play();
    pause();
    toggle_play();
    seek(to: Duration);
    skip_by(delta_secs: i64);
    set_volume(v: f32);
    cycle_mode();
    play_original_online_stream();
    switch_profile(id: ProviderId, uid: &str);
    remove_profile(id: ProviderId, uid: &str);
    request_suggestions(keyword: &str);
    set_search_kind(kind: SearchKind);
    set_search_provider(pid: ProviderId);
    set_search_all();
    load_more_search(pid: ProviderId, keyword: String, kind: SearchKind);
    set_close_to_tray(enabled: bool);
    set_global_hotkeys(enabled: bool);
    set_hotkey_binding(action: &str, binding: Option<String>);
    reset_hotkey_bindings();
    set_audio_cache_mb(mb: u64);
    clear_audio_cache();
    set_quality(q: Quality);
    set_speed(speed: f32);
    set_output_device(name: Option<String>);
    set_asio_device(name: Option<String>);
    set_output_mode(mode: OutputMode);
    enable_direct_chain();
    set_crossfade_ms(ms: u32);
    set_prefer_local_lossless(on: bool);
    set_replay_gain_mode(mode: ReplayGainMode);
    set_eq_enabled(enabled: bool);
    set_eq_preamp(preamp_db: f32);
    set_eq_band_gain(idx: usize, gain_db: f32);
    apply_eq_preset(preset_id: &str);
    reset_eq();
    import_autoeq(text: &str) -> Result<(), String>;
    set_auto_switch_device_eq(on: bool);
    delete_device_eq_profile(device: &str);
    set_sleep_timer(timer: SleepTimer);
}
