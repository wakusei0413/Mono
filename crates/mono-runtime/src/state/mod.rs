//! Application controller: owns the music providers, the audio player, the
//! play queue and all loaded data. Views read it and call its methods; every
//! user-visible change is applied optimistically before any I/O finishes.

mod accounts;
mod cache;
mod charts;
mod comments;
mod home;
mod imports;
mod library;
mod local;
pub mod lx_sources;
mod lyrics;
use crate::matching;
mod navigation;
mod playback;
pub mod plugins;
mod profiles;
use profiles::Profiles;
mod search;
mod settings;
mod stores;
#[cfg(test)]
mod tests;
mod types;

pub use home::{HomeFeed, HomeItem};
pub use types::*;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow};

use mono_audio::{AudioCache, PlaybackBackend, PlaybackState, Player, Status};
use mono_core::{
    AlbumSummary, ArtistSummary, Capability, Chapter, CommentPage, Database, HomeSection,
    HybridPlaylistRecord, Lyrics, MusicProvider, PlayQueue, PlaylistSummary, ProviderId, Quality,
    SearchKind, Track, TrackKey, UserProfile, storage,
};
use mono_provider_local::{LocalPlaylist, LocalProvider};

use crate::runtime;
use stores::{ChartStore, PageStore, PlaybackRuntime, SearchStore, SessionHousekeeping};

pub const SETTINGS_KV_KEY: &str = "settings";
/// Number of recent plays loaded into memory for the Recent page (SQLite keeps full history).
const RECENT_DISPLAY_LIMIT: usize = 500;
const PLAYBACK_SAVE_INTERVAL: Duration = Duration::from_secs(3);
const PREFETCH_REMAINING: Duration = Duration::from_secs(20);
/// Cached lyrics younger than this skip re-fetching from the provider.
const LYRICS_CACHE_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Ignore resume positions earlier than this (just starting a track).
const RESUME_MIN_MS: u64 = 5_000;
/// Once a track reaches this percentage of its duration, clear its saved
/// position so the next play starts from the beginning.
const RESUME_DONE_PERCENT: u64 = 95;
/// What the UI calls "100%": the user found 90% of the raw layout the right
/// size, so all zoom steps are relative to that.
pub const UI_BASE: f32 = 0.9;

/// How long a loaded page counts as fresh before navigating to it again
/// refetches it in the background.
const PAGE_FRESH: Duration = Duration::from_secs(20);
/// A sleep timer fades the volume out over this long before pausing.
const SLEEP_FADE: Duration = Duration::from_secs(15);

/// Wait before asking a station again after an empty or failed batch.
const RADIO_RETRY: Duration = Duration::from_secs(30);
/// Wait before resolving the upcoming track again after it failed. The player
/// ticks every 100 ms, so without this one bad track floods its platform.
const PREFETCH_RETRY: Duration = Duration::from_secs(30);
/// Wait before the comments page may ask for its next page again after a failure.
const COMMENTS_RETRY: Duration = Duration::from_secs(10);

/// How often provider session flags are checked.
const SESSION_CHECK_INTERVAL: Duration = Duration::from_secs(2);
/// Session renewal cadence, measured in wall-clock time so sleep / hibernate
/// wakeups trigger a renewal promptly instead of waiting another 30 minutes.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// Minimum gap between background library syncs (playlists, likes, albums…).
const LIBRARY_SYNC_GAP: Duration = Duration::from_secs(15);

pub struct AppState {
    headless: bool,
    catalog: Arc<crate::online::Catalog>,
    /// Local-First SQLite database shared across desktop and providers.
    db: Arc<Database>,
    /// Implemented providers. Platforms in `ProviderId::all_enabled` that are
    /// missing here are shown as "coming soon" in settings.
    accounts: BTreeMap<ProviderId, Account>,
    profiles: BTreeMap<ProviderId, Profiles>,
    starting: plugins::Starting,
    starts: u64,
    local: Arc<LocalProvider>,
    lx_sources: mono_lx_source::LxSourceManager,
    /// Disk LRU cache shared with the rodio engine.
    audio_cache: Arc<AudioCache>,

    playback: PlaybackRuntime,
    charts: ChartStore,
    search: SearchStore,
    pages: PageStore,
    housekeeping: SessionHousekeeping,

    /// Active local lossless file transparently substituted for the current online track.
    pub current_takeover: Option<LocalTakeoverInfo>,
    /// Actual online source and whether the original only offered a preview.
    pub current_substitute: Option<(ProviderId, bool)>,

    /// Each platform's part of the home page, see [`AppState::home_feed`].
    pub home: BTreeMap<ProviderId, Load<Vec<HomeSection>>>,
    home_stream: home::HomeStream,
    /// Active platform shown in the Discover charts sidebar.
    pub chart_provider: ProviderId,
    /// Active tab on the search page.
    pub search_kind: SearchKind,
    /// Active source on the search page (independent of [`AppState::primary`]).
    /// While `search_all` is on it is the primary platform, the first section.
    pub search_provider: ProviderId,
    /// The search page shows every searchable platform in its own section
    /// (see `search_platforms`) instead of a single source.
    pub search_all: bool,

    /// Active sub-page of the merged 歌单 page.
    pub playlist_tab: PlaylistTab,
    /// Platform filter on the merged library pages (`None` = all).
    pub library_source: Option<ProviderId>,

    pub local_folders: Vec<PathBuf>,
    pub local_track_count: usize,
    pub local_playlists: Vec<LocalPlaylist>,
    pub local_scanning: bool,
    pub importing_audio: bool,
    pub local_enriching: bool,
    opening: local::OpenRequests,
    /// Mono cross-platform hybrid playlists stored locally in SQLite.
    pub hybrid_playlists: Vec<HybridPlaylistRecord>,

    pub route: Route,

    pub queue: PlayQueue,
    pub status: Status,
    pub lyrics: Load<Arc<Lyrics>>,
    pub chorus_ms: Vec<u64>,
    /// Per-track lyric timing offset in milliseconds (`+` shifts lyrics earlier).
    pub lyric_offset_ms: i64,
    /// Titled sections of the current track (e.g. Bilibili 分段章节).
    pub chapters: Vec<Chapter>,
    pub settings: Settings,
    pending: std::cell::RefCell<Vec<PendingTask>>,
    io_waker: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Quality actually delivered for the current track.
    pub stream_quality: Option<Quality>,
    /// Qualities the account can play for the current track (`None` = unknown).
    pub track_qualities: Option<Vec<Quality>>,
    /// "100w+": how many people red-hearted the current track.
    pub like_count: Option<String>,
    pub comments: Load<CommentPage>,
    pub comments_loading_more: bool,
    pub now_tab: NowTab,
    pub comment_view: CommentView,
    /// Play history, most recent first.
    pub recent: Vec<Track>,
    pub artist_tab: ArtistTab,
    pub show_lyrics: bool,
    pub show_queue: bool,

    /// The station feeding the queue, if any.
    pub radio: Option<RadioSession>,
    pub sleep: SleepTimer,
}

type Completion = Box<dyn FnOnce(&mut AppState, &mut Events)>;
type PendingTask = (Completion, Box<dyn Fn() -> bool>);
#[derive(Default)]
pub struct Events {
    pub changed: bool,
    pub messages: Vec<AppEvent>,
}
impl Events {
    fn notify(&mut self) {
        self.changed = true;
    }
    fn emit(&mut self, event: AppEvent) {
        self.messages.push(event);
    }
}
impl AppState {
    /// Register a callback invoked immediately whenever an async `io()` task completes.
    pub fn set_io_waker(&mut self, waker: impl Fn() + Send + Sync + 'static) {
        self.io_waker = Some(Arc::new(waker));
    }

    pub fn pump(&mut self, request: Option<crate::ipc::Request>, cx: &mut Events) {
        let ready: Vec<_> = self
            .pending
            .borrow_mut()
            .extract_if(.., |(_, ready)| ready())
            .map(|(done, _)| done)
            .collect();
        for done in ready {
            done(self, cx);
        }
        if self.housekeeping.last_watch.elapsed() >= Duration::from_millis(800) {
            self.housekeeping.last_watch = Instant::now();
            if self.local.take_watch_dirty() && !self.local_scanning {
                self.rescan_local(cx);
            }
            if self.housekeeping.plugin_folder.take_ready() {
                self.sync_plugins(cx);
            }
        }
        if self.housekeeping.last_check.elapsed() >= SESSION_CHECK_INTERVAL {
            self.housekeeping.last_check = Instant::now();
            self.check_sessions(cx);
            if self.housekeeping.last_keep.elapsed().unwrap_or_default() >= KEEP_ALIVE_INTERVAL {
                self.housekeeping.last_keep = SystemTime::now();
                self.keep_sessions_alive(cx);
            }
        }
        if let Some(crate::ipc::Request(cmd, reply)) = request
            && !reply.is_closed()
        {
            if let crate::Command::Search(id, query, limit) = cmd {
                if let Some(provider) = self.provider(id) {
                    let catalog = self.catalog.clone();
                    runtime::handle().spawn(async move {
                        let result = tokio::time::timeout(
                            Duration::from_secs(18),
                            catalog.search(provider, &query, limit),
                        )
                        .await
                        .unwrap_or_else(|_| Err(anyhow!("search timed out")));
                        let _ = reply.send(result);
                    });
                } else {
                    let _ = reply.send(Err(anyhow!("provider unavailable")));
                }
            } else {
                let _ = reply.send(self.control(cmd, cx));
            }
        }

        self.tick(cx);
    }
}

impl AppState {
    pub fn new(cx: &mut Events, incoming: Option<crate::Handoff>) -> Self {
        Self::open(cx, incoming, false)
    }
    pub fn open(cx: &mut Events, incoming: Option<crate::Handoff>, headless: bool) -> Self {
        let db = Database::shared();
        let mut accounts = BTreeMap::new();
        let mut profiles = BTreeMap::new();
        for id in crate::online::platforms() {
            if let Some(client) = Self::new_client(id) {
                accounts.insert(id, Account::new(client));
            }
        }
        let local = Arc::new(LocalProvider::with_db(db.clone()));
        let local_provider: Arc<dyn MusicProvider> = local.clone();
        accounts.insert(ProviderId::LOCAL, Account::new(local_provider));
        for (id, account) in &mut accounts {
            if let Some(list) = load_account(&db, *id, account) {
                profiles.insert(*id, list);
            }
        }

        let mut settings: Settings = db.kv_get(SETTINGS_KV_KEY).unwrap_or_default();
        settings.theme = settings.theme.sanitized();
        settings.language.apply();
        let lead = accounts::lead_platform(&accounts);
        let search_provider = lead;
        let chart_provider = if accounts
            .get(&lead)
            .is_some_and(|a| a.provider.capabilities().has(Capability::Charts))
        {
            lead
        } else {
            crate::online::default_platform()
        };
        let local_folders = local.folders();
        let local_track_count = local.track_count();
        let local_playlists = local.custom_playlists();
        let audio_cache = Arc::new(AudioCache::new(settings.audio_cache_mb));
        let engine: Arc<dyn PlaybackBackend> = Arc::new(Player::with_cache(audio_cache.clone()));
        settings.volume = sanitize_volume(settings.volume);
        engine.set_volume(settings.volume);
        settings.speed = sanitize_speed(settings.speed);
        engine.set_speed(settings.speed);
        if settings.output_mode == mono_audio::OutputMode::Shared && settings.wasapi_exclusive {
            settings.output_mode = mono_audio::OutputMode::WasapiExclusive;
        }
        settings.wasapi_exclusive = settings.output_mode == mono_audio::OutputMode::WasapiExclusive;
        let startup_device = if settings.output_mode == mono_audio::OutputMode::Asio {
            settings.asio_device.clone()
        } else {
            settings.output_device.clone()
        };
        if settings.output_mode != mono_audio::OutputMode::Shared || startup_device.is_some() {
            engine.set_output_mode_and_device(settings.output_mode, startup_device);
        }
        settings.crossfade_ms = settings.crossfade_ms.min(12_000);
        engine.set_crossfade_ms(settings.crossfade_ms);
        let initial_status = engine.status();
        let initial_device = initial_status.output_device.clone();
        if settings.auto_switch_device_eq
            && let Some(dev) = initial_device.as_deref()
            && let Some(saved_eq) = settings.device_eq_profiles.get(dev).cloned()
        {
            settings.eq = saved_eq;
        }
        engine.set_eq(settings.eq.clone());

        // Restore the saved queue and decide whether to resume its position.
        let dev_autoplay = std::env::var("MONO_DEV_PLAY").is_ok_and(|v| v == "1");
        let mut position_updated_at_ms = 0;
        let (queue, status, restored_session, queue_dirty) =
            if !dev_autoplay && let Some(mut snap) = db.load_playback() {
                snap.queue.sanitize();
                let original_len = snap.queue.len();
                if !retain_enabled_sources(&mut snap.queue) {
                    snap.progress.position_ms = 0;
                    snap.progress.duration_ms = 0;
                    snap.progress.updated_at_ms = 0;
                }
                if let Some(track_dur_ms) = snap.queue.current().map(|t| t.duration_ms) {
                    let mut dirty = original_len != snap.queue.len();
                    if snap.queue.mode() != settings.mode {
                        snap.queue.set_mode(settings.mode);
                        dirty = true;
                    }
                    position_updated_at_ms = snap.progress.updated_at_ms;
                    let dur_ms = snap.progress.duration_ms.max(track_dur_ms);
                    let pos_ms = if dur_ms > 0 {
                        snap.progress.position_ms.min(dur_ms)
                    } else {
                        snap.progress.position_ms
                    };
                    let st = Status {
                        state: PlaybackState::Paused,
                        position: Duration::from_millis(pos_ms),
                        measured_at: None,
                        duration: Duration::from_millis(dur_ms),
                        buffered: 0.0,
                        generation: 0,
                        output_device: initial_status.output_device.clone(),
                        signal_path: initial_status.signal_path.clone(),
                    };
                    (snap.queue, st, true, dirty)
                } else {
                    let mut q = PlayQueue::default();
                    q.set_mode(settings.mode);
                    (q, Status::default(), false, false)
                }
            } else {
                let mut q = PlayQueue::default();
                q.set_mode(settings.mode);
                (q, Status::default(), false, false)
            };

        let recent = db.list_play_history(RECENT_DISPLAY_LIMIT);
        let hybrid_playlists = db.hybrid_playlists();
        let initial_lyric_offset = queue
            .current()
            .map(|t| db.load_lyric_offset(&t.key))
            .unwrap_or(0);
        let track_positions = db
            .list_track_positions()
            .into_iter()
            .map(|((provider, id), pos)| (TrackKey { provider, id }, pos))
            .collect();
        let mut this = Self {
            headless,
            catalog: Default::default(),
            db,
            accounts,
            profiles,
            starting: Default::default(),
            starts: 0,
            local,
            lx_sources: mono_lx_source::LxSourceManager::open_default(),
            audio_cache,
            playback: PlaybackRuntime::new(
                engine,
                initial_device,
                position_updated_at_ms,
                queue_dirty,
                track_positions,
            ),
            charts: ChartStore::default(),
            search: SearchStore::default(),
            pages: PageStore::default(),
            housekeeping: SessionHousekeeping::default(),
            current_takeover: None,
            current_substitute: None,
            home: BTreeMap::new(),
            home_stream: Default::default(),
            chart_provider,
            search_kind: SearchKind::Tracks,
            search_provider,
            search_all: true,
            playlist_tab: PlaylistTab::Created,
            library_source: None,
            local_folders,
            local_track_count,
            local_playlists,
            local_scanning: false,
            importing_audio: false,
            local_enriching: false,
            opening: Default::default(),
            hybrid_playlists,
            route: Route::Home,
            queue,
            status,
            lyrics: Load::Idle,
            chorus_ms: Vec::new(),
            lyric_offset_ms: initial_lyric_offset,
            chapters: Vec::new(),
            settings,
            pending: Default::default(),
            io_waker: None,
            stream_quality: None,
            track_qualities: None,
            like_count: None,
            comments: Load::Idle,
            comments_loading_more: false,
            now_tab: NowTab::Lyrics,
            comment_view: CommentView::Hot,
            recent,
            artist_tab: ArtistTab::Songs,
            show_lyrics: false,
            show_queue: false,
            radio: None,
            sleep: SleepTimer::Off,
        };
        if !headless {
            this.bootstrap(cx);
        }
        if let Some(mut incoming) = incoming {
            incoming.queue.sanitize();
            if !retain_enabled_sources(&mut incoming.queue) {
                incoming.position_ms = 0;
                incoming.playing = false;
            }
            this.set_volume(incoming.volume, cx);
            this.queue = incoming.queue;
            this.settings.mode = this.queue.mode();
            if this.queue.current().is_some() {
                this.load_current(
                    Duration::from_millis(incoming.position_ms),
                    incoming.playing,
                    LoadKind::Fresh,
                    cx,
                );
            } else {
                this.status = Status::default();
            }
        } else if restored_session {
            this.restore_playback_position();
            this.restore_track_metadata(cx);
        }
        if !headless {
            this.apply_dev_start(cx);
        }
        this
    }

    /// Developer shortcut to land directly on a page after a rebuild:
    /// `MONO_DEV_ROUTE=playlist:<id> | daily | search:<keyword> | settings`,
    /// `MONO_DEV_PLAY=1` starts playing it, `MONO_DEV_LYRICS=1` opens lyrics,
    /// `MONO_DEV_PROVIDER=<key>` targets another platform than the primary one.
    fn apply_dev_start(&mut self, cx: &mut Events) {
        if let Ok(key) = std::env::var("MONO_DEV_CHART_PROVIDER")
            && let Some(pid) = ProviderId::from_enabled_key(&key)
        {
            self.select_chart_provider(pid, cx);
        }
        let Ok(spec) = std::env::var("MONO_DEV_ROUTE") else {
            return;
        };
        let dev_provider = std::env::var("MONO_DEV_PROVIDER")
            .ok()
            .and_then(|k| ProviderId::from_enabled_key(&k));
        let primary = dev_provider.unwrap_or_else(|| self.primary());
        self.search_provider = primary;
        // A targeted platform searches only that platform.
        if dev_provider.is_some() {
            self.search_all = false;
        }
        let route = match spec.split_once(':') {
            Some(("playlist", id)) => Route::Playlist(primary, id.to_string()),
            Some(("album", id)) => Route::Album(primary, id.to_string()),
            Some(("search", rest)) => {
                // `search:<keyword>[:tracks|playlists|albums|artists]`
                let (kw, kind) = match rest.rsplit_once(':') {
                    Some((kw, "playlists")) => (kw, SearchKind::Playlists),
                    Some((kw, "albums")) => (kw, SearchKind::Albums),
                    Some((kw, "artists")) => (kw, SearchKind::Artists),
                    Some((kw, "tracks")) => (kw, SearchKind::Tracks),
                    _ => (rest, SearchKind::Tracks),
                };
                let route = Route::Search(kw.to_string());
                self.navigate(route.clone(), cx);
                self.set_search_kind(kind, cx);
                if std::env::var("MONO_DEV_PLAY").is_ok_and(|v| v == "1") {
                    self.play_route_when_ready(route, cx);
                }
                return;
            }
            _ if spec == "daily" => Route::Daily(primary),
            _ if spec == "radio" => Route::Radio(primary),
            _ if spec == "charts" => Route::Charts,
            _ if spec == "playlists" => Route::Playlists,
            _ if spec == "albums" => Route::SavedAlbums,
            _ if spec == "artists" => Route::FollowedArtists,
            _ => return,
        };
        self.navigate(route.clone(), cx);
        if std::env::var("MONO_DEV_PLAY").is_ok_and(|v| v == "1") {
            self.play_route_when_ready(route, cx);
        }
        self.show_lyrics = std::env::var("MONO_DEV_LYRICS").is_ok_and(|v| v == "1");
    }

    /// Run `fut` on the I/O runtime and apply its result on the UI thread.
    fn io<T, F>(
        &self,
        _cx: &mut Events,
        fut: F,
        done: impl FnOnce(&mut Self, Result<T>, &mut Events) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
    {
        struct WakeOnDrop {
            ready: Arc<AtomicBool>,
            waker: Option<Arc<dyn Fn() + Send + Sync>>,
        }
        impl Drop for WakeOnDrop {
            fn drop(&mut self) {
                self.ready.store(true, Ordering::Release);
                if let Some(wake) = self.waker.take() {
                    wake();
                }
            }
        }

        let slot: Arc<Mutex<Option<Result<T>>>> = Arc::new(Mutex::new(None));
        let ready = Arc::new(AtomicBool::new(false));
        let slot_tx = slot.clone();
        let ready_tx = ready.clone();
        let waker = self.io_waker.clone();
        runtime::handle().spawn(async move {
            let guard = WakeOnDrop {
                ready: ready_tx,
                waker,
            };
            let res = fut.await;
            if let Ok(mut guard) = slot_tx.lock() {
                *guard = Some(res);
            }
            drop(guard);
        });
        self.pending.borrow_mut().push((
            Box::new(move |this, cx| {
                let res = slot
                    .lock()
                    .ok()
                    .and_then(|mut guard| guard.take())
                    .unwrap_or_else(|| Err(anyhow!("I/O task panicked")));
                done(this, res, cx);
                cx.notify();
            }),
            Box::new(move || ready.load(Ordering::Acquire)),
        ));
    }

    fn bootstrap(&mut self, cx: &mut Events) {
        let restoring: Vec<ProviderId> = self
            .accounts
            .iter()
            .filter(|(_, a)| a.provider.capabilities().requires_login && a.provider.is_logged_in())
            .map(|(id, _)| *id)
            .collect();
        for id in restoring {
            self.restore_account(id, cx);
        }
        // Initialize local account immediately (no login required).
        if let Some(a) = self.accounts.get_mut(&ProviderId::LOCAL) {
            a.user = Some(UserProfile {
                id: "local".into(),
                nickname: ProviderId::LOCAL.name().to_string(),
                avatar_url: None,
            });
        }
        self.sync_local_account(cx);
        if !self.local_folders.is_empty() {
            self.rescan_local(cx);
        }
        self.load_home(cx);
    }

    pub fn take_db_startup_warning(&self) -> Option<mono_core::DatabaseStartupWarning> {
        self.db.take_startup_warning()
    }

    /// Save playback state and cleanly stop playback backends right before the process exits.
    pub fn prepare_for_quit(&mut self) {
        self.playback.listening.finish(&self.db, "shutdown");
        self.flush_updated_sessions();
        self.save_playback();
        for backend in &self.playback.backends {
            backend.shutdown();
        }
    }

    /// Evict non-essential in-memory page/search/chart caches and shrink SQLite
    /// buffers when entering background/tray mode. Evicted pages re-hydrate
    /// instantaneously from SQLite `page_cache` if revisited.
    pub fn trim_memory(&mut self) {
        let keep_daily = self.shown_dailies();
        let active_route = self.route.clone();
        self.pages
            .entries
            .retain(|r, _| *r == active_route || keep_daily.contains(r));
        self.pages.entries.shrink_to_fit();
        self.pages
            .loaded_at
            .retain(|r, _| self.pages.entries.contains_key(r));
        self.pages.loaded_at.shrink_to_fit();
        self.pages
            .accessed_at
            .retain(|r, _| self.pages.entries.contains_key(r));
        self.pages.accessed_at.shrink_to_fit();

        let active_search = match &self.route {
            Route::Search(kw) => Some(kw.clone()),
            _ => None,
        };
        self.search
            .results
            .retain(|(_, kw, _), _| active_search.as_deref() == Some(kw.as_str()));
        self.search.results.shrink_to_fit();
        self.search
            .exhausted
            .retain(|k| self.search.results.contains_key(k));
        self.search.exhausted.shrink_to_fit();

        if self.route == Route::Charts {
            let pid = self.chart_provider;
            let sel = self.selected_chart_id(pid);
            self.charts
                .details
                .retain(|(p, id), _| *p == pid && sel.as_deref() == Some(id.as_str()));
        } else {
            self.charts.details.clear();
        }
        self.charts.details.shrink_to_fit();
        self.charts
            .loaded_at
            .retain(|k, _| self.charts.details.contains_key(k));
        self.charts.loaded_at.shrink_to_fit();

        let active_artist = match &self.route {
            Route::Artist(pid, id) => Some((*pid, id.clone())),
            _ => None,
        };
        self.pages
            .artist_albums
            .retain(|k, _| active_artist.as_ref() == Some(k));
        self.pages.artist_albums.shrink_to_fit();

        self.search.suggestions.retain(|k, _| k.is_empty());
        self.search.suggestions.shrink_to_fit();

        self.db.shrink_memory();
    }
}

pub(super) fn sanitize_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        Settings::default().volume
    }
}

pub(super) fn sanitize_speed(speed: f32) -> f32 {
    if speed.is_finite() {
        speed.clamp(mono_audio::MIN_SPEED, mono_audio::MAX_SPEED)
    } else {
        1.0
    }
}

/// Sign a fresh client in with the saved session and show the library as it was
/// last seen. `None` for platforms without accounts.
fn load_account(db: &Database, id: ProviderId, account: &mut Account) -> Option<Profiles> {
    if !account.provider.capabilities().requires_login {
        return None;
    }
    let list = Profiles::load(id, db, &session_file(id)).unwrap_or_else(|e| {
        let backup = Profiles::backup_corrupt(id);
        log::warn!(
            "{}: unreadable account store ({e}); backed up to {backup:?} and reset to empty",
            id.key(),
        );
        Profiles::default()
    });
    if let Some((user, session)) = list.current() {
        account.provider.import_session(session);
        account.user = Some(user.clone());
        if let Some(user) = db.load_account_profile(id).filter(|u| u.id == user.id) {
            account.user = Some(user);
            if let Some(playlists) = db.load_collection::<Vec<PlaylistSummary>>(id, "playlists") {
                account.playlists = playlists;
            }
            if let Some(liked) = db.load_collection::<Vec<String>>(id, "liked") {
                account.liked = liked.into_iter().collect();
            }
            if let Some(albums) = db.load_collection::<Vec<AlbumSummary>>(id, "saved_albums") {
                account.saved_albums = albums;
            }
            if let Some(artists) = db.load_collection::<Vec<ArtistSummary>>(id, "followed_artists")
            {
                account.followed_artists = artists;
            }
        }
    } else if let Some(session) = storage::load_secret(&session_file(id)) {
        account.provider.import_session(&session);
    }
    Some(list)
}

/// Preserve playback order and report whether the old position still applies.
fn retain_enabled_sources(queue: &mut PlayQueue) -> bool {
    if queue.tracks().iter().all(|t| t.key.provider.enabled()) {
        return true;
    }
    let keep_current = queue.current().is_some_and(|t| t.key.provider.enabled());
    let mut tracks = Vec::new();
    let indices: Vec<_> = queue
        .tracks()
        .iter()
        .map(|track| {
            track.key.provider.enabled().then(|| {
                tracks.push(track.clone());
                tracks.len() - 1
            })
        })
        .collect();
    let cursor = queue.cursor().unwrap_or(0);
    let before = queue.order()[..cursor]
        .iter()
        .filter(|&&i| indices[i].is_some())
        .count();
    let order: Vec<_> = queue.order().iter().filter_map(|&i| indices[i]).collect();
    let next = (!order.is_empty()).then_some(if before < order.len() { before } else { 0 });
    *queue = PlayQueue::from_parts(tracks, order, next, queue.mode());
    keep_current
}
