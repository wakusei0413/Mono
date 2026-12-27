//! UniFFI bindings of the Mono core for the native mobile apps.
//!
//! [`AppState`] is not `Send`, so one `mono-core` thread owns it: calls from the
//! app are queued to that thread, and every visible change comes back through
//! [`CoreListener`]. Nothing here blocks the caller.

#[cfg(target_os = "android")]
mod android;
pub mod contract;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod crystal;
mod login;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod lyrics;
mod models;
mod pages;
mod plugins;
mod updates;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use mono_audio::OutputMode;
use mono_core::{MusicProvider, PlayMode, PlayQueue, ProviderId, SearchKind, SearchResults, Track};
use mono_runtime::preferences::Language;
use mono_runtime::state::{AppEvent, AppState, Events, Route, SleepTimer};

pub use login::{LoginState, QrCode};
pub use models::*;
pub use pages::*;
pub use plugins::*;
pub use updates::*;

uniffi::setup_scaffolding!();

/// Poll interval while audio is playing or loading.
const ACTIVE_TICK: Duration = Duration::from_millis(100);
/// Poll interval while nothing plays; finished I/O wakes the thread earlier.
const IDLE_TICK: Duration = Duration::from_millis(1000);
/// Position error (against steady playback) that is worth reporting: the
/// lyrics would visibly miss the voice.
const POSITION_DRIFT_MS: i64 = 20;

type Job = Box<dyn FnOnce(&mut Session, &mut Events) + Send>;

enum Message {
    Run(Job),
    /// An asynchronous request finished.
    Wake,
    Quit,
}

/// Receives state from the core, always on the core's own thread.
#[uniffi::export(with_foreign)]
pub trait CoreListener: Send + Sync {
    /// Sent on every change except steady progress: between two calls the
    /// position advances by itself while `state` is `Playing`.
    fn on_player(&self, player: PlayerState);
    /// The page opened last, whenever it changes.
    fn on_page(&self, page: PageState);
    fn on_home(&self, home: HomeState);
    fn on_library(&self, library: LibraryState);
    /// The `like_key` of every liked song.
    fn on_liked(&self, ids: Vec<String>);
    fn on_charts(&self, charts: ChartsState);
    fn on_search(&self, search: SearchState);
    /// Hot searches for an empty `keyword`, else completions of it.
    fn on_suggestions(&self, keyword: String, items: Vec<String>);
    fn on_queue(&self, tracks: Vec<TrackItem>, index: u32);
    fn on_lyrics(&self, lyrics: LyricsState);
    /// Of the current song, in order; most have none.
    fn on_chapters(&self, chapters: Vec<ChapterItem>);
    fn on_comments(&self, comments: CommentsState);
    fn on_settings(&self, settings: SettingsState);
    /// Every platform of the app, and the key of the one that fills the home,
    /// charts and library pages.
    fn on_accounts(&self, accounts: Vec<AccountItem>, source: String);
    fn on_login(&self, state: LoginState);
    fn on_local(&self, local: LocalState);
    /// Only in an app that updates itself, see [`MonoCore::start_updates`].
    fn on_update(&self, update: UpdateState);
    fn on_plugins(&self, plugins: PluginsState);
    fn on_message(&self, text: String, is_error: bool);
}

#[uniffi::export(with_foreign)]
pub trait CacheSizeListener: Send + Sync {
    fn on_cache_size(&self, bytes: u64);
}

#[uniffi::export(with_foreign)]
pub trait FileDetailsListener: Send + Sync {
    /// `None` when the file is not in the library.
    fn on_details(&self, details: Option<FileDetails>);
}

#[derive(uniffi::Object)]
pub struct MonoCore {
    tx: Sender<Message>,
}

#[uniffi::export]
impl MonoCore {
    /// Start the core with its files under `data_dir`; `packages` are the
    /// plugins that come with the app. Only one per process.
    #[uniffi::constructor]
    pub fn new(
        data_dir: String,
        packages: Arc<dyn PluginPackages>,
        listener: Arc<dyn CoreListener>,
    ) -> Arc<Self> {
        // Shown by Xcode and `simctl launch --console`.
        #[cfg(target_os = "ios")]
        let _ = env_logger::Builder::new()
            .filter_level(log::LevelFilter::Info)
            .parse_default_env()
            .try_init();
        static DATA_DIR: Once = Once::new();
        // SAFETY: the first core sets it before any Mono thread exists.
        DATA_DIR.call_once(|| unsafe { std::env::set_var("MONO_DATA_DIR", &data_dir) });
        let read = move |name: &str| packages.read(name.into()).context("not in the app");
        let packages = mono_runtime::state::plugins::Packages::new(read);
        mono_runtime::state::plugins::setup(PathBuf::from(data_dir).join("plugins"), packages);
        let (tx, rx) = mpsc::channel();
        let waker = tx.clone();
        std::thread::Builder::new()
            .name("mono-core".into())
            .spawn(move || run(rx, waker, listener))
            .expect("spawn core thread");
        Arc::new(Self { tx })
    }

    /// Show a page: it loads if needed and is sent through `on_page` and its
    /// siblings until another one opens. Opening a failed page retries it.
    pub fn open(&self, route: PageRoute) {
        self.run(move |s, cx| s.open(route, cx));
    }

    /// The next batch of the home feed.
    pub fn load_more_home(&self) {
        self.run(|s, cx| s.app.load_more_home(cx));
    }

    /// Reload the open page from the server.
    pub fn refresh(&self) {
        self.run(|s, cx| s.app.refresh(cx));
    }

    /// Show the charts of another platform.
    pub fn set_chart_source(&self, provider: String) {
        self.run(move |s, cx| {
            let pid = provider_of(&provider);
            s.charts_of = Some(pid);
            s.app.select_chart_provider(pid, cx);
            s.publish_pages();
        });
    }

    /// Search one platform, or all of them.
    pub fn set_search_source(&self, provider: Option<String>) {
        self.run(move |s, cx| match provider {
            Some(provider) => s.app.set_search_provider(provider_of(&provider), cx),
            None => s.app.set_search_all(cx),
        });
    }

    /// Queue the results of the platform that `track` is from and start with it.
    pub fn play_search_result(&self, keyword: String, track: TrackItem) {
        self.run(move |s, cx| {
            let pid = provider_of(&track.provider);
            let page = s.app.search_result_for(pid, &keyword, SearchKind::Tracks);
            if let Some(SearchResults::Tracks(tracks)) = page.ready().map(|p| &p.results)
                && let Some(start) = tracks.iter().position(|t| t.id() == track.id)
            {
                s.app.play_list(tracks, start, cx);
            }
        });
    }

    pub fn load_more_page(&self, route: PageRoute) {
        self.run(move |s, cx| {
            if let PageRoute::Artist { provider, id } = route {
                s.app
                    .load_more_artist_tracks(provider_of(&provider), id, cx);
            }
        });
    }

    pub fn set_search_tab(&self, tab: SearchTab) {
        self.run(move |s, cx| s.app.set_search_kind(tab.into(), cx));
    }

    pub fn load_more_search(&self) {
        self.run(|s, cx| {
            if let Route::Search(keyword) = s.app.route.clone()
                && !s.app.searching_all()
            {
                let kind = s.app.search_kind;
                let source = s.app.search_provider;
                s.app.load_more_search(source, keyword, kind, cx);
            }
        });
    }

    /// Ask for completions of `keyword`, or hot searches when it is empty.
    pub fn suggest(&self, keyword: String) {
        self.run(move |s, cx| {
            let keyword = keyword.trim().to_string();
            s.app.request_suggestions(&keyword, cx);
            s.sent.suggestions_for = Some(keyword);
            s.publish_pages();
        });
    }

    /// Queue every track of a loaded page and start at `track_id`, or at the top.
    pub fn play_page(&self, route: PageRoute, track_id: Option<String>) {
        self.run(move |s, cx| {
            let tracks = s.tracks_of(&route);
            let start = match &track_id {
                Some(id) => tracks.iter().position(|t| t.id() == id),
                None => Some(0),
            };
            if let Some(start) = start {
                s.app.play_list(&tracks, start, cx);
            }
        });
    }

    /// Queue the songs of a loaded page in another order: `order` lists their
    /// places on the page, `start` is a place in `order`.
    pub fn play_page_in_order(&self, route: PageRoute, order: Vec<u32>, start: u32) {
        self.run(move |s, cx| {
            let tracks = s.tracks_of(&route);
            let sorted: Vec<Track> = order
                .iter()
                .filter_map(|at| tracks.get(*at as usize).cloned())
                .collect();
            s.app.play_list(&sorted, start as usize, cx);
        });
    }

    pub fn shuffle_page(&self, route: PageRoute) {
        self.run(move |s, cx| {
            let tracks = s.tracks_of(&route);
            s.app.play_shuffled(&tracks, cx);
        });
    }

    /// Play a page as soon as it has loaded, without showing it.
    pub fn play_when_ready(&self, route: PageRoute) {
        self.run(move |s, cx| {
            if let Some(route) = route.resolve(&s.app) {
                s.app.play_route_when_ready(route, cx);
            }
        });
    }

    pub fn play_tracks(&self, tracks: Vec<TrackItem>, start: u32) {
        self.run(move |s, cx| {
            let tracks: Vec<Track> = tracks.into_iter().map(Track::from).collect();
            s.app.play_list(&tracks, start as usize, cx);
        });
    }

    pub fn play_next(&self, track: TrackItem) {
        self.run(move |s, cx| s.app.play_next(track.into(), cx));
    }

    /// Start a station of songs similar to `track`.
    pub fn play_similar(&self, track: TrackItem) {
        self.run(move |s, cx| s.app.start_similar_radio(track.into(), cx));
    }

    pub fn play_queue_index(&self, index: u32) {
        self.run(move |s, cx| s.app.play_queue_index(index as usize, cx));
    }

    pub fn remove_from_queue(&self, index: u32) {
        self.run(move |s, cx| s.app.remove_from_queue(index as usize, cx));
    }

    pub fn move_in_queue(&self, from: u32, to: u32) {
        self.run(move |s, cx| s.app.move_in_queue(from as usize, to as usize, cx));
    }

    pub fn clear_queue(&self) {
        self.run(|s, cx| {
            s.cleared = Some((
                s.app.queue.clone(),
                s.app.playhead().position,
                s.app.is_playing(),
            ));
            s.app.clear_queue(cx);
        });
    }

    /// Bring back what `clear_queue` dropped last.
    pub fn undo_clear_queue(&self) {
        self.run(|s, cx| {
            if let Some((queue, at, playing)) = s.cleared.take() {
                s.app.restore_queue(queue, at, playing, cx);
            }
        });
    }

    pub fn toggle_like(&self, track: TrackItem) {
        self.run(move |s, cx| s.app.toggle_like(&track.into(), cx));
    }

    /// Collect or follow what a loaded page shows, or undo it.
    pub fn toggle_collect(&self, route: PageRoute) {
        self.run(move |s, cx| {
            if let Some((route, page)) = s.shown_page(&route) {
                s.app.toggle_collect(&route, &page, cx);
            }
        });
    }

    pub fn add_to_playlist(&self, playlist_id: String, track: TrackItem) {
        self.run(move |s, cx| {
            let track = Track::from(track);
            s.app
                .add_track_to_playlist(track.key.provider, playlist_id, track, cx)
        });
    }

    pub fn remove_from_playlist(&self, provider: String, playlist_id: String, track_id: String) {
        self.run(move |s, cx| {
            s.app
                .remove_track_from_playlist(provider_of(&provider), playlist_id, track_id, cx)
        });
    }

    pub fn create_playlist(&self, provider: String, name: String, track: Option<TrackItem>) {
        self.run(move |s, cx| {
            s.app
                .create_playlist(provider_of(&provider), name, track.map(Track::from), cx);
        });
    }

    /// Create a playlist of Mono itself, which can mix platforms.
    pub fn create_hybrid(&self, name: String, track: Option<TrackItem>) {
        self.run(move |s, cx| {
            s.app
                .create_hybrid_playlist(name, track.map(Track::from), cx);
        });
    }

    pub fn add_to_hybrid(&self, id: String, track: TrackItem) {
        self.run(move |s, cx| s.app.add_track_to_hybrid_playlist(id, track.into(), cx));
    }

    pub fn remove_from_hybrid(&self, id: String, track: TrackItem) {
        self.run(move |s, cx| {
            s.app
                .remove_track_from_hybrid_playlist(id, Track::from(track).key, cx)
        });
    }

    /// Rename an `editable` page.
    pub fn rename_playlist(&self, route: PageRoute, name: String) {
        self.run(move |s, cx| match route {
            PageRoute::Hybrid { id } => s.app.rename_hybrid_playlist(id, name, cx),
            PageRoute::Playlist { id, .. } => {
                if let Err(e) = s.app.rename_local_playlist(id, name, cx) {
                    s.listener.on_message(e.to_string(), true);
                }
            }
            _ => {}
        });
    }

    /// Delete an `editable` page, which the app has left already.
    pub fn delete_playlist(&self, route: PageRoute) {
        self.run(move |s, cx| {
            s.forget(&route);
            match route {
                PageRoute::Hybrid { id } => s.app.delete_hybrid_playlist(id, cx),
                PageRoute::Playlist { id, .. } => s.app.delete_local_playlist(id, cx),
                _ => {}
            }
        });
    }

    pub fn clear_recent(&self) {
        self.run(|s, cx| s.app.clear_recent(cx));
    }

    pub fn load_more_comments(&self) {
        self.run(|s, cx| s.app.load_more_comments(cx));
    }

    pub fn toggle_comment_like(&self, comment_id: String) {
        self.run(move |s, cx| s.app.toggle_comment_like(&comment_id, cx));
    }

    pub fn post_comment(&self, content: String) {
        self.run(move |s, cx| {
            s.app.post_comment(content, cx);
        });
    }

    pub fn adjust_lyric_offset(&self, delta_ms: i64) {
        self.run(move |s, cx| s.app.adjust_lyric_offset(delta_ms, cx));
    }

    /// Again, after the lyrics failed to load.
    pub fn reload_lyrics(&self) {
        self.run(|s, cx| s.app.reload_lyrics(cx));
    }

    pub fn toggle_translation(&self) {
        self.run(|s, cx| s.app.toggle_lyric_translation(cx));
    }

    pub fn toggle_romaji(&self) {
        self.run(|s, cx| s.app.toggle_lyric_romaji(cx));
    }

    pub fn set_quality(&self, quality: AudioQuality) {
        self.run(move |s, cx| s.app.set_quality(quality.into(), cx));
    }

    pub fn set_motion(&self, on: bool) {
        self.run(move |s, cx| s.app.set_motion(on, cx));
    }

    pub fn set_visual_effects(&self, on: bool) {
        self.run(move |s, cx| s.app.set_visual_effects(on, cx));
    }

    pub fn set_autoplay(&self, on: bool) {
        self.run(move |s, cx| s.app.set_autoplay(on, cx));
    }

    pub fn set_speed(&self, speed: f32) {
        self.steer(move |s, cx| s.app.set_speed(speed, cx));
    }

    pub fn set_crossfade_ms(&self, ms: u32) {
        self.run(move |s, cx| s.app.set_crossfade_ms(ms, cx));
    }

    pub fn set_loudness(&self, loudness: Loudness) {
        self.run(move |s, cx| s.app.set_replay_gain_mode(loudness.into(), cx));
    }

    pub fn set_eq_enabled(&self, on: bool) {
        self.run(move |s, cx| s.app.set_eq_enabled(on, cx));
    }

    pub fn set_eq_preamp(&self, db: f32) {
        self.run(move |s, cx| s.app.set_eq_preamp(db, cx));
    }

    pub fn set_eq_band(&self, index: u32, db: f32) {
        self.run(move |s, cx| s.app.set_eq_band_gain(index as usize, db, cx));
    }

    /// One of [`eq_presets`], turned on.
    pub fn apply_eq_preset(&self, id: String) {
        self.run(move |s, cx| {
            s.app.apply_eq_preset(&id, cx);
            s.app.set_eq_enabled(true, cx);
        });
    }

    /// Take over a headphone correction of AutoEQ or Equalizer APO.
    pub fn import_eq(&self, text: String) {
        self.run(move |s, cx| {
            if let Err(e) = s.app.import_autoeq(&text, cx) {
                s.listener.on_message(e, true);
            }
        });
    }

    /// Remember an equalizer for every output and switch with it.
    pub fn set_eq_per_device(&self, on: bool) {
        self.run(move |s, cx| s.app.set_auto_switch_device_eq(on, cx));
    }

    /// The device that plays music now, as the system calls it.
    pub fn set_output_name(&self, name: Option<String>) {
        self.run(move |s, cx| s.app.set_output_name(name, cx));
    }

    pub fn set_prefer_local(&self, on: bool) {
        self.run(move |s, cx| s.app.set_prefer_local_lossless(on, cx));
    }

    /// Leave the file on the phone that plays instead of the online song.
    pub fn play_online(&self) {
        self.run(|s, cx| s.app.play_original_online_stream(cx));
    }

    /// `auto`, `zh-CN` or `en`.
    pub fn set_language(&self, key: String) {
        self.run(move |s, cx| {
            if let Some(language) = Language::ALL.into_iter().find(|l| l.key() == key) {
                s.app.set_language(language, cx);
            }
        });
    }

    /// Hand a USB DAC to Mono alone, at each track's own sample rate.
    pub fn set_exclusive(&self, on: bool) {
        self.run(move |s, _| s.set_exclusive(on));
    }

    /// A USB DAC was plugged in or is gone.
    pub fn outputs_changed(&self) {
        self.run(|s, _| {
            if s.app.settings.output_mode.is_exclusive() {
                s.set_exclusive(true);
            }
        });
    }

    /// Switch to another saved account of a platform.
    pub fn switch_profile(&self, provider: String, id: String) {
        self.run(move |s, cx| s.app.switch_profile(provider_of(&provider), &id, cx));
    }

    /// Forget a saved account; the active one is signed out.
    pub fn remove_profile(&self, provider: String, id: String) {
        self.run(move |s, cx| s.app.remove_profile(provider_of(&provider), &id, cx));
    }

    /// The folders on the phone whose music belongs to the library.
    pub fn set_local_folders(&self, folders: Vec<String>) {
        self.run(move |s, _| {
            let wanted: Vec<PathBuf> = folders.into_iter().map(PathBuf::from).collect();
            // The page shows the outcome; the announcements are for the desktop.
            let mut quiet = Events::default();
            for old in s.app.local_folders.clone() {
                if !wanted.contains(&old) {
                    s.app.remove_local_folder(old, &mut quiet);
                }
            }
            let known = s.app.local_folders.clone();
            let new = wanted.into_iter().filter(|f| !known.contains(f)).collect();
            s.app.add_local_folders(new, &mut quiet);
            s.rescan = true;
        });
    }

    /// Measure the songs whose files do not tell how loud they are.
    pub fn scan_loudness(&self) {
        self.run(|s, cx| s.app.scan_local_loudness(cx));
    }

    /// What is known about a song file, sent to `listener`.
    pub fn read_file_details(&self, track_id: String, listener: Arc<dyn FileDetailsListener>) {
        self.run(move |s, _| {
            listener.on_details(s.app.local_track_details(&track_id).map(FileDetails::from))
        });
    }

    pub fn rescan_local(&self) {
        self.run(|s, _| s.rescan = true);
    }

    /// Stop the music after `minutes`; 0 turns the timer off.
    pub fn set_sleep_minutes(&self, minutes: u32) {
        self.run(move |s, cx| {
            let timer = match minutes {
                0 => SleepTimer::Off,
                m => SleepTimer::At(Instant::now() + Duration::from_secs(u64::from(m) * 60)),
            };
            s.app.set_sleep_timer(timer, cx);
        });
    }

    pub fn sleep_after_track(&self) {
        self.run(|s, cx| s.app.set_sleep_timer(SleepTimer::AfterTrack, cx));
    }

    pub fn set_cache_limit_mb(&self, mb: u64) {
        self.run(move |s, cx| s.app.set_audio_cache_mb(mb, cx));
    }

    pub fn clear_cache(&self) {
        self.run(|s, cx| s.app.clear_audio_cache(cx));
    }

    /// Bytes of cached audio on disk, sent to `listener`.
    pub fn read_cache_size(&self, listener: Arc<dyn CacheSizeListener>) {
        self.run(move |s, _| listener.on_cache_size(s.app.audio_cache_stats().bytes));
    }

    pub fn play(&self) {
        self.steer(|s, cx| s.app.play(cx));
    }

    pub fn pause(&self) {
        self.steer(|s, cx| s.app.pause(cx));
    }

    pub fn next(&self) {
        self.run(|s, cx| s.app.next(cx));
    }

    pub fn previous(&self) {
        self.run(|s, cx| s.app.previous(cx));
    }

    pub fn seek(&self, position_ms: u64) {
        self.steer(move |s, cx| s.app.seek(Duration::from_millis(position_ms), cx));
    }

    pub fn set_repeat_mode(&self, mode: RepeatMode) {
        self.run(move |s, cx| s.app.set_mode(mode.into(), cx));
    }

    /// Save the queue and position; call when the app goes to the background.
    pub fn save(&self) {
        self.run(|s, _| s.app.save_playback());
    }
}

impl MonoCore {
    fn run(&self, job: impl FnOnce(&mut Session, &mut Events) + Send + 'static) {
        let _ = self.tx.send(Message::Run(Box::new(job)));
    }

    /// The app already shows the outcome: answer with the real state, even if
    /// that is the one sent last.
    fn steer(&self, job: impl FnOnce(&mut Session, &mut Events) + Send + 'static) {
        self.run(move |s, cx| {
            job(s, cx);
            s.sent_player = None;
        });
    }
}

impl Drop for MonoCore {
    fn drop(&mut self) {
        let _ = self.tx.send(Message::Quit);
    }
}

struct Session {
    app: AppState,
    listener: Arc<dyn CoreListener>,
    sent_player: Option<(PlayerState, Instant)>,
    /// The queue cleared last, its position and whether it was playing.
    cleared: Option<(PlayQueue, Duration, bool)>,
    sent: pages::Sent,
    sent_accounts: Option<(Vec<AccountItem>, ProviderId)>,
    /// The platform chosen on the charts page; the lead platform otherwise.
    charts_of: Option<ProviderId>,
    /// The folders changed or may have: look again once the running scan is done.
    rescan: bool,
    tx: Sender<Message>,
    login: login::Login,
    /// `verify_login` runs; its error or the new account ends the sign-in.
    verifying: Option<Arc<dyn MusicProvider>>,
    updater: Option<updates::Updater>,
    plugins: plugins::Manager,
}

fn run(rx: mpsc::Receiver<Message>, waker: Sender<Message>, listener: Arc<dyn CoreListener>) {
    let on_panic = listener.clone();
    let outcome = catch_unwind(AssertUnwindSafe(move || {
        let mut cx = Events::default();
        let tx = waker.clone();
        let mut app = AppState::new(&mut cx, None);
        app.set_io_waker(move || {
            let _ = waker.send(Message::Wake);
        });
        // The phone's volume keys control the level.
        app.set_volume(1.0, &mut cx);
        let mut session = Session {
            app,
            listener,
            sent_player: None,
            cleared: None,
            sent: Default::default(),
            sent_accounts: None,
            charts_of: None,
            rescan: false,
            tx,
            login: Default::default(),
            verifying: None,
            updater: None,
            plugins: Default::default(),
        };
        session.publish(cx);
        loop {
            let tick = if session.app.is_playing() {
                ACTIVE_TICK
            } else {
                IDLE_TICK
            };
            let mut cx = Events::default();
            match rx.recv_timeout(tick) {
                Ok(Message::Run(job)) => job(&mut session, &mut cx),
                Ok(Message::Wake) | Err(RecvTimeoutError::Timeout) => {}
                Ok(Message::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            }
            session.app.pump(None, &mut cx);
            if session.rescan && !session.app.local_scanning {
                session.rescan = false;
                session.app.rescan_local(&mut cx);
            }
            session.publish(cx);
        }
        session.app.prepare_for_quit();
    }));
    if outcome.is_err() {
        log::error!("the core thread panicked");
        on_panic.on_message("Mono core crashed".into(), true);
    }
}

impl Session {
    fn set_exclusive(&mut self, on: bool) {
        let mode = if on {
            OutputMode::WasapiExclusive
        } else {
            OutputMode::Shared
        };
        // What it announces is about Windows; the settings show the real state.
        self.app.set_output_mode(mode, &mut Events::default());
    }

    fn publish(&mut self, events: Events) {
        for event in events.messages {
            match event {
                AppEvent::Notify(text) => {
                    // `verify_login` announces success, also for the same user again.
                    if self.verifying.take().is_some() {
                        self.set_login(LoginState::Done);
                        self.reload_search();
                    }
                    self.listener.on_message(text, false);
                }
                AppEvent::Error(error) => match self.verifying.take() {
                    Some(client) => self.set_login(login::failed(client.as_ref(), error)),
                    None => self.listener.on_message(error, true),
                },
                AppEvent::SessionExpired(id) => log::warn!("{} session expired", id.key()),
                // The app navigates and updates by itself.
                AppEvent::Navigated | AppEvent::LanguageChanged | AppEvent::QuitForUpdate => {}
            }
        }
        if events.changed || self.sent_player.is_none() {
            self.publish_plugins();
            self.publish_account();
            self.publish_player();
            self.publish_pages();
        } else {
            // The output opens in its own time and tells nobody.
            self.publish_settings();
        }
        self.publish_update();
    }

    fn publish_account(&mut self) {
        let now = (self.accounts(), self.app.primary());
        if self.sent_accounts.as_ref() == Some(&now) {
            return;
        }
        self.listener
            .on_accounts(now.0.clone(), now.1.key().to_string());
        self.sent_accounts = Some(now);
        self.reload_search();
    }

    /// Results depend on the account and are dropped when it changes.
    fn reload_search(&mut self) {
        if let Route::Search(keyword) = self.app.route.clone() {
            let kind = self.app.search_kind;
            for pid in self.searched() {
                self.app.load_search_from(
                    pid,
                    keyword.clone(),
                    kind,
                    false,
                    &mut Events::default(),
                );
            }
        }
    }

    fn tracks_of(&self, route: &PageRoute) -> Vec<Track> {
        self.shown_page(route)
            .map(|(_, page)| page.tracks.to_vec())
            .unwrap_or_default()
    }

    fn publish_player(&mut self) {
        let now = PlayerState::of(&self.app);
        let at = Instant::now();
        if let Some((sent, sent_at)) = &self.sent_player
            && !now.differs_from(sent, at - *sent_at, POSITION_DRIFT_MS)
        {
            return;
        }
        self.listener.on_player(now.clone());
        self.sent_player = Some((now, at));
    }
}

/// Each text in pinyin: in full, a line break, then its initials.
#[uniffi::export]
pub fn pinyin(texts: Vec<String>) -> Vec<String> {
    texts
        .iter()
        .map(|text| {
            let (full, initials) = mono_core::pinyin_keys(text);
            format!("{full}\n{initials}")
        })
        .collect()
}

/// `url` resized by the platform's image CDN to about `px` physical pixels.
#[uniffi::export]
pub fn cover_url(url: String, px: u32) -> String {
    let n = [128, 256, 512, 800, 1024]
        .into_iter()
        .find(|&b| b >= px)
        .unwrap_or(1024);
    if url.contains("music.126.net") || url.contains("music.163.com") {
        let sep = if url.contains('?') { '&' } else { '?' };
        // Android blocks cleartext HTTP; the CDN serves the same path over TLS.
        let url = url.replacen("http://", "https://", 1);
        return format!("{url}{sep}param={n}y{n}");
    }
    if url.contains("hdslb.com") && !url.contains('?') {
        let base = url.split('@').next().unwrap_or(&url);
        let base = base.replacen("http://", "https://", 1);
        return format!("{base}@{n}w_{n}h_1c.webp");
    }
    url
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RepeatMode {
    All,
    One,
    Shuffle,
}

impl From<RepeatMode> for PlayMode {
    fn from(mode: RepeatMode) -> Self {
        match mode {
            RepeatMode::All => PlayMode::RepeatAll,
            RepeatMode::One => PlayMode::RepeatOne,
            RepeatMode::Shuffle => PlayMode::Shuffle,
        }
    }
}

impl From<PlayMode> for RepeatMode {
    fn from(mode: PlayMode) -> Self {
        match mode {
            PlayMode::RepeatAll => RepeatMode::All,
            PlayMode::RepeatOne => RepeatMode::One,
            PlayMode::Shuffle => RepeatMode::Shuffle,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_use_https_and_a_cdn_size() {
        assert_eq!(
            cover_url("http://p1.music.126.net/a.jpg".into(), 300),
            "https://p1.music.126.net/a.jpg?param=512y512"
        );
        assert_eq!(
            cover_url("https://i0.hdslb.com/b.jpg@100w".into(), 100),
            "https://i0.hdslb.com/b.jpg@128w_128h_1c.webp"
        );
    }

    #[test]
    fn steady_progress_is_not_reported() {
        let sent = PlayerState {
            track: None,
            state: PlayState::Playing,
            position_ms: 1_000,
            starts_in_ms: 0,
            duration_ms: 60_000,
            speed: 1.0,
            repeat_mode: RepeatMode::All,
            queue_index: 0,
            queue_len: 1,
            quality: None,
            substitute: None,
            like_count: None,
        };
        let mut now = sent.clone();
        now.position_ms = 6_100;
        assert!(!now.differs_from(&sent, Duration::from_secs(5), 400));
        // Sound that is still on its way is no news once its start was reported.
        let mut waiting = sent.clone();
        waiting.starts_in_ms = 300;
        now.position_ms = 5_800;
        assert!(!now.differs_from(&waiting, Duration::from_millis(5_100), 20));
        assert!(now.differs_from(&sent, Duration::from_millis(5_100), 20));
        // Faster playback is steady too.
        let mut fast = sent.clone();
        fast.speed = 1.5;
        let mut later = fast.clone();
        later.position_ms = 7_000;
        assert!(!later.differs_from(&fast, Duration::from_secs(4), 20));
        now.position_ms = 30_000;
        assert!(now.differs_from(&sent, Duration::from_secs(5), 400));
        let mut paused = sent.clone();
        paused.state = PlayState::Paused;
        assert!(paused.differs_from(&sent, Duration::ZERO, 400));
    }
}
