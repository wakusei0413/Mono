//! Application controller: owns the music providers, the audio player, the
//! play queue and all loaded data. Views read it and call its methods; every
//! user-visible change is applied optimistically before any I/O finishes.

mod accounts;
mod charts;
mod comments;
mod library;
mod local;
mod lyrics;
mod matching;
mod navigation;
mod playback;
mod search;
mod settings;
mod types;
mod updater;

pub use types::*;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use gpui_kit::*;
use mono_audio::{AudioCache, PlaybackBackend, PlaybackState, Player, Status};
use mono_core::{
    AlbumSummary, ArtistSummary, BackendKind, Capability, Chapter, Chart, ChartSummary,
    CommentPage, Database, HomeSection, HybridPlaylistRecord, Lyrics, MusicProvider, PlayQueue,
    PlaylistSummary, ProviderId, Quality, SearchKind, SearchPage, StreamSource, Track, TrackKey,
    UserProfile, storage,
};
use mono_provider_applemusic::AppleMusicProvider;
use mono_provider_bilibili::BilibiliProvider;
use mono_provider_local::{LocalPlaylist, LocalProvider};
use mono_provider_netease::NetEaseProvider;
use mono_provider_qqmusic::QqMusicProvider;
use mono_provider_spotify::SpotifyProvider;
use mono_provider_ytmusic::YouTubeMusicProvider;

use crate::runtime;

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

/// How often provider session flags are checked.
const SESSION_CHECK_INTERVAL: Duration = Duration::from_secs(2);
/// Session renewal cadence, in [`SESSION_CHECK_INTERVAL`] ticks (30 min).
const KEEP_ALIVE_EVERY_TICKS: u32 = 15 * 60;

/// Minimum gap between background library syncs (playlists, likes, albums…).
const LIBRARY_SYNC_GAP: Duration = Duration::from_secs(15);

/// Upper bounds for in-memory view caches (SQLite retains full offline caches).
const MAX_CACHED_PAGES: usize = 12;
const MAX_CACHED_SEARCHES: usize = 12;
const MAX_CACHED_CHARTS: usize = 6;
const MAX_CACHED_ARTIST_ALBUMS: usize = 12;

pub struct AppState {
    /// Local-First SQLite database shared across desktop and providers.
    db: Arc<Database>,
    /// Implemented providers. Platforms in `ProviderId::ALL` that are
    /// missing here are shown as "coming soon" in settings.
    accounts: BTreeMap<ProviderId, Account>,
    local: Arc<LocalProvider>,
    /// Disk LRU cache shared with the rodio engine.
    audio_cache: Arc<AudioCache>,
    /// Playback engines; the player bar and SMTC only see `backend()`.
    backends: Vec<Arc<dyn PlaybackBackend>>,
    active_backend: BackendKind,
    /// Stream behind the current generation (for expiry checks).
    current_stream: Option<StreamSource>,
    /// Whether the current track already got one fresh URL after expiring.
    stream_refreshed: bool,
    /// Pre-resolved stream URL & pre-buffered audio for the upcoming track.
    prefetched: Option<PrefetchedStream>,
    /// Upcoming `(track, quality)` whose `stream()` call is currently in flight.
    prefetching: Option<(TrackKey, Quality)>,
    /// Next track already pre-loaded into the audio engine for gapless/crossfade handoff.
    queued_next: Option<QueuedNextTrack>,
    /// Active local lossless file transparently substituted for the current online track.
    pub current_takeover: Option<LocalTakeoverInfo>,
    /// If set to the current track key, skip local lossless auto-takeover for this play.
    bypass_local_takeover: Option<TrackKey>,
    /// Last output device name seen by per-device EQ auto-switching.
    last_eq_device: Option<String>,
    /// Last time playback position was written to SQLite (throttles periodic saves).
    last_playback_save: Instant,
    /// Queue structure/cursor/mode changed since last full `playback_queue` write.
    queue_dirty: bool,

    pub home: Load<Vec<HomeSection>>,
    /// Active platform shown in the Discover charts sidebar.
    pub chart_provider: ProviderId,
    /// Available charts per platform.
    chart_lists: HashMap<ProviderId, Load<Vec<ChartSummary>>>,
    chart_lists_loaded_at: HashMap<ProviderId, Instant>,
    /// Selected chart id per platform.
    chart_selected: HashMap<ProviderId, String>,
    /// Loaded chart entries per `(platform, chart_id)`.
    chart_details: HashMap<(ProviderId, String), Load<Arc<Chart>>>,
    chart_loaded_at: HashMap<(ProviderId, String), Instant>,
    pages: HashMap<Route, Load<TrackPage>>,
    searches: HashMap<(ProviderId, String, SearchKind), Load<SearchPage>>,
    search_loading_more: HashSet<(ProviderId, String, SearchKind)>,
    search_exhausted: HashSet<(ProviderId, String, SearchKind)>,
    /// Active tab on the search page.
    pub search_kind: SearchKind,
    /// Active source on the search page (independent of `settings.primary`).
    /// While `search_all` is on it is the primary platform, the first section.
    pub search_provider: ProviderId,
    /// The search page shows every searchable platform in its own section
    /// (see `search_platforms`) instead of a single source.
    pub search_all: bool,
    /// Search-box dropdown: suggestions per keyword ("" = hot searches) from
    /// the primary platform.
    suggestions: HashMap<String, Load<Vec<String>>>,

    /// Active sub-page of the merged 歌单 page.
    pub playlist_tab: PlaylistTab,
    /// Platform filter on the merged library pages (`None` = all).
    pub library_source: Option<ProviderId>,
    /// Platform last shown for each per-platform entry (我喜欢的音乐 / 每日推荐).
    feed_pick: HashMap<Feed, ProviderId>,
    /// When each page in `pages` last finished loading.
    page_loaded_at: HashMap<Route, Instant>,
    /// Last access instant for LRU eviction of in-memory `pages`.
    page_accessed_at: HashMap<Route, Instant>,
    /// Last background sync of the signed-in accounts' libraries.
    library_synced_at: Option<Instant>,

    pub local_folders: Vec<PathBuf>,
    pub local_track_count: usize,
    pub local_playlists: Vec<LocalPlaylist>,
    pub local_scanning: bool,
    pub local_enriching: bool,
    /// Mono cross-platform hybrid playlists stored locally in SQLite.
    pub hybrid_playlists: Vec<HybridPlaylistRecord>,

    pub route: Route,
    back_stack: Vec<Route>,

    pub queue: PlayQueue,
    pub status: Status,
    pub lyrics: Load<Lyrics>,
    /// Per-track lyric timing offset in milliseconds (`+` shifts lyrics earlier).
    pub lyric_offset_ms: i64,
    /// Titled sections of the current track (e.g. Bilibili 分段章节).
    pub chapters: Vec<Chapter>,
    /// Saved resume positions per track (`(position_ms, duration_ms)`).
    track_positions: HashMap<TrackKey, (u64, u64)>,
    pub settings: Settings,
    pub update: crate::updater::UpdateState,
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
    artist_albums: HashMap<(ProviderId, String), Load<Vec<AlbumSummary>>>,
    artist_loading_more: HashSet<(ProviderId, String)>,
    artist_exhausted: HashSet<(ProviderId, String)>,
    pub show_lyrics: bool,
    pub show_queue: bool,

    /// Bumped on every new track so stale async results are dropped.
    play_token: u64,
    /// Player generation belonging to `play_token`.
    loaded_generation: Option<u64>,
    /// Consecutive tracks that failed to resolve; stops auto-skip loops.
    failures: u32,
    /// Start playing this route as soon as its tracks are loaded.
    autoplay_route: Option<Route>,
    _ticker: Task<()>,
    _local_watcher: Task<()>,
    _update_checker: Task<()>,
    _session_watch: Task<()>,
    /// The station feeding the queue, if any.
    pub radio: Option<RadioSession>,
    radio_fetching: bool,
    radio_retry_at: Option<Instant>,
    pub sleep: SleepTimer,
    sleep_fading: bool,
    sleep_shown_sec: u64,
}

impl EventEmitter<AppEvent> for AppState {}

impl AppState {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let db = Database::shared();
        let mut accounts = BTreeMap::new();
        let netease: Arc<dyn MusicProvider> = Arc::new(NetEaseProvider::new());
        let qqmusic: Arc<dyn MusicProvider> = Arc::new(QqMusicProvider::new());
        let ytmusic: Arc<dyn MusicProvider> = Arc::new(YouTubeMusicProvider::new());
        let spotify: Arc<dyn MusicProvider> = Arc::new(SpotifyProvider::new());
        let applemusic: Arc<dyn MusicProvider> = Arc::new(AppleMusicProvider::new());
        let bilibili: Arc<dyn MusicProvider> = Arc::new(BilibiliProvider::new());
        let local = Arc::new(LocalProvider::with_db(db.clone()));
        let local_provider: Arc<dyn MusicProvider> = local.clone();
        accounts.insert(ProviderId::NetEase, Account::new(netease));
        accounts.insert(ProviderId::QqMusic, Account::new(qqmusic));
        accounts.insert(ProviderId::YouTubeMusic, Account::new(ytmusic));
        accounts.insert(ProviderId::Spotify, Account::new(spotify));
        accounts.insert(ProviderId::AppleMusic, Account::new(applemusic));
        accounts.insert(ProviderId::Bilibili, Account::new(bilibili));
        accounts.insert(ProviderId::Local, Account::new(local_provider));
        for (id, account) in &mut accounts {
            if account.provider.capabilities().requires_login
                && let Some(session) = storage::load_secret_and_migrate(&session_file(*id))
            {
                account.provider.import_session(&session);
                // Local-First hydration: populate cached profile & library immediately
                // while `restore_account` verifies and refreshes in the background.
                if let Some(user) = db.load_account_profile(*id) {
                    account.user = Some(user);
                    if let Some(playlists) =
                        db.load_collection::<Vec<PlaylistSummary>>(*id, "playlists")
                    {
                        account.playlists = playlists;
                    }
                    if let Some(liked) = db.load_collection::<Vec<String>>(*id, "liked") {
                        account.liked = liked.into_iter().collect();
                    }
                    if let Some(albums) =
                        db.load_collection::<Vec<AlbumSummary>>(*id, "saved_albums")
                    {
                        account.saved_albums = albums;
                    }
                    if let Some(artists) =
                        db.load_collection::<Vec<ArtistSummary>>(*id, "followed_artists")
                    {
                        account.followed_artists = artists;
                    }
                }
            }
        }

        let mut settings: Settings = db.kv_get(SETTINGS_KV_KEY).unwrap_or_default();
        crate::theme::migrate_legacy_theme_file(&db, &mut settings);
        settings.theme = settings.theme.sanitized();
        settings.language.apply();
        // Keep the Run key in sync with the persisted preference (creates it on
        // first run and refreshes the command after an update moves the exe).
        if let Err(err) = crate::autostart::sync(settings.auto_start) {
            log::warn!("autostart: failed to sync startup setting: {err}");
        }
        if !accounts
            .get(&settings.primary)
            .is_some_and(|a| a.provider.capabilities().has(Capability::Home))
        {
            settings.primary = ProviderId::NetEase;
        }
        let search_provider = settings.primary;
        let chart_provider = if accounts
            .get(&settings.primary)
            .is_some_and(|a| a.provider.capabilities().has(Capability::Charts))
        {
            settings.primary
        } else {
            ProviderId::NetEase
        };
        let cached_home = db
            .load_collection::<Vec<HomeSection>>(settings.primary, "home")
            .map(Load::Ready)
            .unwrap_or(Load::Idle);
        let local_folders = local.folders();
        let local_track_count = local.track_count();
        let local_playlists = local.custom_playlists();
        crate::ui::widgets::set_scale(settings.ui_scale * UI_BASE);
        crate::theme::apply(&settings.theme, None, cx);
        let audio_cache = Arc::new(AudioCache::new(settings.audio_cache_mb));
        let engine: Arc<dyn PlaybackBackend> = Arc::new(Player::with_cache(audio_cache.clone()));
        engine.set_volume(settings.volume);
        settings.speed = settings
            .speed
            .clamp(mono_audio::MIN_SPEED, mono_audio::MAX_SPEED);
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

        // Restore saved playback queue and progress (paused at last position).
        let dev_autoplay = std::env::var("MONO_DEV_PLAY").is_ok_and(|v| v == "1");
        let (queue, status, restored_session, queue_dirty) =
            if !dev_autoplay && let Some(mut snap) = db.load_playback() {
                snap.queue.sanitize();
                if let Some(track_dur_ms) = snap.queue.current().map(|t| t.duration_ms) {
                    let mut dirty = false;
                    if snap.queue.mode() != settings.mode {
                        snap.queue.set_mode(settings.mode);
                        dirty = true;
                    }
                    let dur_ms = snap.duration_ms.max(track_dur_ms);
                    let pos_ms = if dur_ms > 0 {
                        snap.position_ms.min(dur_ms)
                    } else {
                        snap.position_ms
                    };
                    let st = Status {
                        state: PlaybackState::Paused,
                        position: Duration::from_millis(pos_ms),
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

        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        });

        let local_for_watch = local.clone();
        let local_watcher = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(800))
                    .await;
                if local_for_watch.take_watch_dirty()
                    && this
                        .update(cx, |this, cx| {
                            if !this.local_scanning {
                                log::info!("local folder change detected, rescanning");
                                this.rescan_local(cx);
                            }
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

        // Session health: notice rejected sessions within a couple of seconds,
        // and renew sessions (QQ musickey, NetEase token) every half hour.
        let session_watch = cx.spawn(async move |this, cx| {
            let mut ticks: u32 = 0;
            loop {
                cx.background_executor().timer(SESSION_CHECK_INTERVAL).await;
                ticks = ticks.wrapping_add(1);
                let renew = ticks.is_multiple_of(KEEP_ALIVE_EVERY_TICKS);
                let ok = this.update(cx, |this, cx| {
                    this.check_sessions(cx);
                    if renew {
                        this.keep_sessions_alive(cx);
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        });

        let recent = db.list_play_history(RECENT_DISPLAY_LIMIT);
        let hybrid_playlists = db.hybrid_playlists();
        let initial_lyric_offset = queue
            .current()
            .map(|t| db.load_lyric_offset(&t.key))
            .unwrap_or(0);
        let track_positions: HashMap<TrackKey, (u64, u64)> = db
            .list_track_positions()
            .into_iter()
            .map(|((provider, id), pos)| (TrackKey { provider, id }, pos))
            .collect();
        let mut this = Self {
            db,
            accounts,
            local,
            audio_cache,
            backends: vec![engine],
            active_backend: BackendKind::Engine,
            current_stream: None,
            stream_refreshed: false,
            prefetched: None,
            prefetching: None,
            queued_next: None,
            current_takeover: None,
            bypass_local_takeover: None,
            last_eq_device: initial_device,
            last_playback_save: Instant::now(),
            queue_dirty,
            home: cached_home,
            chart_provider,
            chart_lists: HashMap::new(),
            chart_lists_loaded_at: HashMap::new(),
            chart_selected: HashMap::new(),
            chart_details: HashMap::new(),
            chart_loaded_at: HashMap::new(),
            pages: HashMap::new(),
            searches: HashMap::new(),
            search_loading_more: HashSet::new(),
            search_exhausted: HashSet::new(),
            search_kind: SearchKind::Tracks,
            search_provider,
            search_all: true,
            suggestions: HashMap::new(),
            playlist_tab: PlaylistTab::Created,
            library_source: None,
            feed_pick: HashMap::new(),
            page_loaded_at: HashMap::new(),
            page_accessed_at: HashMap::new(),
            library_synced_at: None,
            local_folders,
            local_track_count,
            local_playlists,
            local_scanning: false,
            local_enriching: false,
            hybrid_playlists,
            route: Route::Home,
            back_stack: Vec::new(),
            queue,
            status,
            lyrics: Load::Idle,
            lyric_offset_ms: initial_lyric_offset,
            chapters: Vec::new(),
            track_positions,
            settings,
            update,
            stream_quality: None,
            track_qualities: None,
            like_count: None,
            comments: Load::Idle,
            comments_loading_more: false,
            now_tab: NowTab::Lyrics,
            comment_view: CommentView::Hot,
            recent,
            artist_tab: ArtistTab::Songs,
            artist_albums: HashMap::new(),
            artist_loading_more: HashSet::new(),
            artist_exhausted: HashSet::new(),
            show_lyrics: false,
            show_queue: false,
            play_token: 0,
            loaded_generation: None,
            failures: 0,
            autoplay_route: None,
            _ticker: ticker,
            _local_watcher: local_watcher,
            _update_checker: update_checker,
            _session_watch: session_watch,
            radio: None,
            radio_fetching: false,
            radio_retry_at: None,
            sleep: SleepTimer::Off,
            sleep_fading: false,
            sleep_shown_sec: 0,
        };
        this.bootstrap(cx);
        if restored_session {
            this.restore_track_metadata(cx);
        }
        this.apply_dev_start(cx);
        this
    }

    /// Developer shortcut to land directly on a page after a rebuild:
    /// `MONO_DEV_ROUTE=playlist:<id> | daily | search:<keyword> | settings`,
    /// `MONO_DEV_PLAY=1` starts playing it, `MONO_DEV_LYRICS=1` opens lyrics,
    /// `MONO_DEV_PROVIDER=<key>` targets another platform than the primary one.
    fn apply_dev_start(&mut self, cx: &mut Context<Self>) {
        if let Ok(key) = std::env::var("MONO_DEV_CHART_PROVIDER")
            && let Some(pid) = ProviderId::from_key(&key)
        {
            self.select_chart_provider(pid, cx);
        }
        let Ok(spec) = std::env::var("MONO_DEV_ROUTE") else {
            return;
        };
        let dev_provider = std::env::var("MONO_DEV_PROVIDER")
            .ok()
            .and_then(|k| ProviderId::from_key(&k));
        let primary = dev_provider.unwrap_or(self.settings.primary);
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
        cx: &mut Context<Self>,
        fut: F,
        done: impl FnOnce(&mut Self, Result<T>, &mut Context<Self>) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
    {
        let handle = runtime::handle().spawn(fut);
        cx.spawn(async move |this, cx| {
            let res = handle.await.unwrap_or_else(|e| Err(anyhow!(e)));
            if let Err(e) = &res {
                if mono_core::is_unsupported(e) {
                    log::debug!("{e:#}");
                } else {
                    log::warn!("{e:#}");
                }
            }
            let _ = this.update(cx, |this, cx| {
                done(this, res, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn bootstrap(&mut self, cx: &mut Context<Self>) {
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
        if let Some(a) = self.accounts.get_mut(&ProviderId::Local) {
            a.user = Some(UserProfile {
                id: "local".into(),
                nickname: ProviderId::Local.name().to_string(),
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
        self.save_playback();
        for backend in &self.backends {
            backend.shutdown();
        }
    }

    /// Evict non-essential in-memory page/search/chart caches and shrink SQLite
    /// buffers when entering background/tray mode. Evicted pages re-hydrate
    /// instantaneously from SQLite `page_cache` if revisited.
    pub fn trim_memory(&mut self) {
        let keep_daily = (self.route == Route::Home).then(|| Route::Daily(self.primary()));
        let active_route = self.route.clone();
        self.pages
            .retain(|r, _| *r == active_route || keep_daily.as_ref().is_some_and(|d| d == r));
        self.pages.shrink_to_fit();
        self.page_loaded_at
            .retain(|r, _| self.pages.contains_key(r));
        self.page_loaded_at.shrink_to_fit();
        self.page_accessed_at
            .retain(|r, _| self.pages.contains_key(r));
        self.page_accessed_at.shrink_to_fit();

        let active_search = match &self.route {
            Route::Search(kw) => Some(kw.clone()),
            _ => None,
        };
        self.searches
            .retain(|(_, kw, _), _| active_search.as_deref() == Some(kw.as_str()));
        self.searches.shrink_to_fit();
        self.search_exhausted
            .retain(|k| self.searches.contains_key(k));
        self.search_exhausted.shrink_to_fit();

        if self.route == Route::Charts {
            let pid = self.chart_provider;
            let sel = self.selected_chart_id(pid);
            self.chart_details
                .retain(|(p, id), _| *p == pid && sel.as_deref() == Some(id.as_str()));
        } else {
            self.chart_details.clear();
        }
        self.chart_details.shrink_to_fit();
        self.chart_loaded_at
            .retain(|k, _| self.chart_details.contains_key(k));
        self.chart_loaded_at.shrink_to_fit();

        let active_artist = match &self.route {
            Route::Artist(pid, id) => Some((*pid, id.clone())),
            _ => None,
        };
        self.artist_albums
            .retain(|k, _| active_artist.as_ref() == Some(k));
        self.artist_albums.shrink_to_fit();

        self.suggestions.retain(|k, _| k.is_empty());
        self.suggestions.shrink_to_fit();

        self.db.shrink_memory();
    }

    pub(super) fn prune_pages(&mut self) {
        if self.pages.len() <= MAX_CACHED_PAGES {
            return;
        }
        let keep_daily = (self.route == Route::Home).then(|| Route::Daily(self.primary()));
        let mut candidates: Vec<(Route, Instant)> = self
            .pages
            .keys()
            .filter(|r| **r != self.route && !keep_daily.as_ref().is_some_and(|d| d == *r))
            .map(|r| {
                let ts = self
                    .page_accessed_at
                    .get(r)
                    .or_else(|| self.page_loaded_at.get(r))
                    .copied()
                    .unwrap_or_else(Instant::now);
                (r.clone(), ts)
            })
            .collect();
        candidates.sort_by_key(|(_, t)| *t);
        let drop_n = self.pages.len().saturating_sub(MAX_CACHED_PAGES);
        for (route, _) in candidates.into_iter().take(drop_n) {
            self.pages.remove(&route);
            self.page_loaded_at.remove(&route);
            self.page_accessed_at.remove(&route);
        }
    }

    pub(super) fn prune_searches(&mut self) {
        if self.searches.len() <= MAX_CACHED_SEARCHES {
            return;
        }
        let active_kw = match &self.route {
            Route::Search(kw) => Some(kw.clone()),
            _ => None,
        };
        let to_remove: Vec<_> = self
            .searches
            .keys()
            .filter(|(_, kw, _)| active_kw.as_deref() != Some(kw.as_str()))
            .take(self.searches.len().saturating_sub(MAX_CACHED_SEARCHES))
            .cloned()
            .collect();
        for key in to_remove {
            self.searches.remove(&key);
            self.search_exhausted.remove(&key);
        }
    }

    pub(super) fn prune_charts(&mut self) {
        if self.chart_details.len() <= MAX_CACHED_CHARTS {
            return;
        }
        let pid = self.chart_provider;
        let sel = self.selected_chart_id(pid);
        let mut candidates: Vec<((ProviderId, String), Instant)> = self
            .chart_details
            .keys()
            .filter(|(p, id)| !(*p == pid && sel.as_deref() == Some(id.as_str())))
            .map(|k| {
                let ts = self
                    .chart_loaded_at
                    .get(k)
                    .copied()
                    .unwrap_or_else(Instant::now);
                (k.clone(), ts)
            })
            .collect();
        candidates.sort_by_key(|(_, t)| *t);
        let drop_n = self.chart_details.len().saturating_sub(MAX_CACHED_CHARTS);
        for (key, _) in candidates.into_iter().take(drop_n) {
            self.chart_details.remove(&key);
            self.chart_loaded_at.remove(&key);
        }
    }

    pub(super) fn prune_artist_albums(&mut self) {
        if self.artist_albums.len() <= MAX_CACHED_ARTIST_ALBUMS {
            return;
        }
        let active = match &self.route {
            Route::Artist(pid, id) => Some((*pid, id.clone())),
            _ => None,
        };
        let to_remove: Vec<_> = self
            .artist_albums
            .keys()
            .filter(|k| active.as_ref() != Some(*k))
            .take(
                self.artist_albums
                    .len()
                    .saturating_sub(MAX_CACHED_ARTIST_ALBUMS),
            )
            .cloned()
            .collect();
        for key in to_remove {
            self.artist_albums.remove(&key);
        }
    }
}
