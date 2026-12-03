//! Application controller: owns the music providers, the audio player, the
//! play queue and all loaded data. Views read it and call its methods; every
//! user-visible change is applied optimistically before any I/O finishes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use gpui_kit::*;
use mono_audio::{
    AudioCache, CacheStats, CachedAudioMeta, DEFAULT_CACHE_LIMIT_MB, DEFAULT_PREFETCH_BYTES,
    LoadRequest, PlaybackBackend, PlaybackEvent, PlaybackState, Player, PrefetchRequest, Status,
};
use mono_core::{
    AlbumSummary, ArtistSummary, BackendKind, Capability, Chapter, Chart, ChartSummary, CommentPage,
    Database, DelegatedPlayback, HomeSection, Lyrics, MusicProvider, PlayMode, PlayQueue,
    PlaybackRoute, PlaylistSummary, ProviderCapabilities, ProviderId, Quality, SearchKind,
    SearchPage, SearchResults, StreamSource, Track, TrackKey, UserProfile, is_unsupported, now_ms,
    storage,
};
use mono_provider_bilibili::BilibiliProvider;
use mono_provider_local::{LOCAL_ALL_ID, LOCAL_LIKED_ID, LocalPlaylist, LocalProvider};
use mono_provider_netease::NetEaseProvider;
use mono_provider_qqmusic::QqMusicProvider;
use mono_provider_spotify::SpotifyProvider;
use mono_provider_ytmusic::YouTubeMusicProvider;
use rust_i18n::t;
use serde::{Deserialize, Serialize};

use crate::runtime;
use crate::spotify_player::SpotifyPlayer;

const SETTINGS_KV_KEY: &str = "settings";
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

fn session_file(id: ProviderId) -> String {
    format!("{}-session.json", id.key())
}

fn route_cache_key(route: &Route) -> Option<(ProviderId, String)> {
    match route {
        Route::Daily(p) => Some((*p, format!("daily:{}", p.key()))),
        Route::Playlist(p, id) if *p != ProviderId::Local => {
            Some((*p, format!("playlist:{}:{}", p.key(), id)))
        }
        Route::Album(p, id) if *p != ProviderId::Local => {
            Some((*p, format!("album:{}:{}", p.key(), id)))
        }
        Route::Artist(p, id) if *p != ProviderId::Local => {
            Some((*p, format!("artist:{}:{}", p.key(), id)))
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
    Home,
    Daily(ProviderId),
    /// A platform's personal radio (私人 FM).
    Radio(ProviderId),
    Playlist(ProviderId, String),
    /// Multi-platform official song popularity / heat charts (发现 -> 排行榜).
    Charts,
    Search(String),
    Album(ProviderId, String),
    Artist(ProviderId, String),
    /// The user's playlists / saved albums / followed artists, merged across
    /// every signed-in platform (filtered by `library_source`).
    Playlists,
    SavedAlbums,
    FollowedArtists,
    /// Locally recorded play history.
    Recent,
}

#[derive(Debug, Clone, Default)]
pub enum Load<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(v) => Some(v),
            _ => None,
        }
    }
}

/// A page that shows a list of tracks (playlist, daily, search results).
#[derive(Debug, Clone)]
pub struct TrackPage {
    pub title: PageTitle,
    pub subtitle: PageSubtitle,
    pub cover_url: Option<String>,
    pub is_liked_list: bool,
    /// Draw the cover as a circle (artist pages).
    pub round_cover: bool,
    pub tracks: Arc<Vec<Track>>,
}

/// Serializable snapshot of a [`TrackPage`] for SQLite `page_cache`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedTrackPage {
    title: PageTitle,
    subtitle: PageSubtitle,
    cover_url: Option<String>,
    is_liked_list: bool,
    round_cover: bool,
    tracks: Vec<Track>,
}

impl From<&TrackPage> for CachedTrackPage {
    fn from(p: &TrackPage) -> Self {
        Self {
            title: p.title.clone(),
            subtitle: p.subtitle.clone(),
            cover_url: p.cover_url.clone(),
            is_liked_list: p.is_liked_list,
            round_cover: p.round_cover,
            tracks: (*p.tracks).clone(),
        }
    }
}

impl From<CachedTrackPage> for TrackPage {
    fn from(c: CachedTrackPage) -> Self {
        Self {
            title: c.title,
            subtitle: c.subtitle,
            cover_url: c.cover_url,
            is_liked_list: c.is_liked_list,
            round_cover: c.round_cover,
            tracks: Arc::new(c.tracks),
        }
    }
}

/// Page heading that may be platform content or a Mono label.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PageTitle {
    /// Platform-supplied title (playlist / album / artist name).
    Text(String),
    Daily,
    Radio,
    Recent,
    Liked,
}

impl PageTitle {
    pub fn display(&self) -> String {
        match self {
            PageTitle::Text(text) => text.clone(),
            PageTitle::Daily => t!("page.daily").into_owned(),
            PageTitle::Radio => t!("page.radio").into_owned(),
            PageTitle::Recent => t!("page.recent").into_owned(),
            PageTitle::Liked => t!("sidebar.liked").into_owned(),
        }
    }

    /// The raw provider name, when this page has one.
    pub fn raw(&self) -> Option<&str> {
        match self {
            PageTitle::Text(text) => Some(text),
            _ => None,
        }
    }
}

/// Track-page subtitle assembled from provider data at render time, so a
/// language switch does not require reloading the page.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PageSubtitle {
    Daily {
        count: usize,
    },
    Radio {
        count: usize,
    },
    Playlist {
        creator: Option<String>,
        count: usize,
        plays: u64,
    },
    Album {
        artist: String,
        count: usize,
    },
    Artist {
        count: usize,
        albums: u64,
    },
    Recent {
        count: usize,
    },
}

impl PageSubtitle {
    pub fn display(&self) -> String {
        match self {
            PageSubtitle::Daily { count } => {
                t!("page.daily_subtitle", count = track_count(*count)).into_owned()
            }
            PageSubtitle::Radio { count } => {
                t!("page.radio_subtitle", count = track_count(*count)).into_owned()
            }
            PageSubtitle::Playlist {
                creator,
                count,
                plays,
            } => {
                let mut text = track_count(*count);
                if let Some(creator) = creator {
                    text = format!("{creator} · {text}");
                }
                if *plays > 0 {
                    text = format!(
                        "{text} · {}",
                        t!("page.plays", count = mono_core::format_count(*plays))
                    );
                }
                text
            }
            PageSubtitle::Album { artist, count } => t!(
                "page.album_subtitle",
                artist = artist,
                count = track_count(*count)
            )
            .into_owned(),
            PageSubtitle::Artist { count, albums } => {
                t!("page.artist_subtitle", count = count, albums = albums).into_owned()
            }
            PageSubtitle::Recent { count } => {
                t!("page.recent_subtitle", count = track_count(*count)).into_owned()
            }
        }
    }
}

/// "N 首" / "N songs" / "1 song".
fn track_count(n: usize) -> String {
    if n == 1 {
        t!("common.track_count_one", count = n).into_owned()
    } else {
        t!("common.track_count", count = n).into_owned()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// When the queue runs out, keep playing similar songs.
    pub autoplay: bool,
    /// Loudness normalization from the platforms' gain data.
    pub normalize: bool,
    pub volume: f32,
    pub quality: Quality,
    pub mode: PlayMode,
    /// Optional whole-UI zoom (1.0 = 100%), from Settings → 界面大小.
    #[serde(rename = "zoom")]
    pub ui_scale: f32,
    /// Platform used for the home page and search.
    pub primary: ProviderId,
    /// Sidebar nodes whose open state differs from their default.
    pub sidebar_toggled: BTreeSet<String>,
    /// Hide the window to the system tray when clicking close instead of exiting.
    pub close_to_tray: bool,
    /// Register system-wide global media hotkeys (`Ctrl+Alt+...`).
    pub global_hotkeys: bool,
    /// Disk budget for cached audio streams in MiB (0 disables caching).
    pub audio_cache_mb: u64,
    /// UI language; `Auto` follows the system language.
    pub language: crate::i18n::Language,
    /// Preferred Velopack release channel (`Auto` follows the installed track).
    pub update_channel: crate::updater::UpdateChannel,
    /// Check GitHub Releases automatically on startup and periodically in the background.
    pub auto_check_updates: bool,
    /// Show the translation / secondary line in desktop lyrics.
    pub desktop_lyrics_translation: bool,
    /// Font size (logical px) of the active line in desktop lyrics.
    pub desktop_lyrics_font_size: f32,
    /// Playback speed multiplier (1.0 = normal, pitch-preserving).
    pub speed: f32,
    /// Render subtitles/lyrics as a readable transcript instead of centered scrolling lyrics.
    pub transcript_mode: bool,
    /// Preferred audio output device name (`None` = follow system default).
    pub output_device: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            autoplay: true,
            normalize: true,
            volume: 0.8,
            quality: Quality::Higher,
            mode: PlayMode::RepeatAll,
            ui_scale: 1.0,
            primary: ProviderId::NetEase,
            sidebar_toggled: BTreeSet::new(),
            close_to_tray: true,
            global_hotkeys: true,
            audio_cache_mb: DEFAULT_CACHE_LIMIT_MB,
            language: crate::i18n::Language::Auto,
            update_channel: crate::updater::UpdateChannel::Auto,
            auto_check_updates: true,
            desktop_lyrics_translation: true,
            desktop_lyrics_font_size: 24.0,
            speed: 1.0,
            transcript_mode: false,
            output_device: None,
        }
    }
}

struct PrefetchedStream {
    key: (TrackKey, Quality),
    cache_key: String,
    source: StreamSource,
}

/// A sidebar entry backed by one page per platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Feed {
    /// 我喜欢的音乐.
    Liked,
    /// 每日推荐.
    Daily,
    /// 私人 FM.
    Radio,
}

impl Feed {
    fn capability(self) -> Capability {
        match self {
            Feed::Liked => Capability::LikedTracks,
            Feed::Daily => Capability::Daily,
            Feed::Radio => Capability::Radio,
        }
    }
}

/// Right-hand column of the now-playing page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NowTab {
    #[default]
    Lyrics,
    Chapters,
    Comments,
}

/// Which comments the now-playing page lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommentView {
    /// Highlighted ("精彩") comments.
    #[default]
    Hot,
    Latest,
}

/// Sub-page of the merged 歌单 page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaylistTab {
    /// Created by the user (excluding the liked list).
    #[default]
    Created,
    /// Collected from other users.
    Collected,
}

/// How long a loaded page counts as fresh before navigating to it again
/// refetches it in the background.
const PAGE_FRESH: Duration = Duration::from_secs(20);
/// A sleep timer fades the volume out over this long before pausing.
const SLEEP_FADE: Duration = Duration::from_secs(15);

/// When playback should stop by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SleepTimer {
    #[default]
    Off,
    At(Instant),
    /// When the current track ends.
    AfterTrack,
}

/// Wait before asking a station again after an empty or failed batch.
const RADIO_RETRY: Duration = Duration::from_secs(30);

/// A station that keeps the queue going (私人 FM, similar songs, autoplay).
#[derive(Debug, Clone)]
pub struct RadioSession {
    pub provider: ProviderId,
    /// `None` for the personal station, else the track it started from.
    pub seed: Option<String>,
}

/// How often provider session flags are checked.
const SESSION_CHECK_INTERVAL: Duration = Duration::from_secs(2);
/// Session renewal cadence, in [`SESSION_CHECK_INTERVAL`] ticks (30 min).
const KEEP_ALIVE_EVERY_TICKS: u32 = 15 * 60;

/// Minimum gap between background library syncs (playlists, likes, albums…).
const LIBRARY_SYNC_GAP: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArtistTab {
    #[default]
    Songs,
    Albums,
}

pub enum AppEvent {
    Notify(String),
    Error(String),
    /// The route changed; views reset scroll positions.
    Navigated,
    /// The UI language changed; views refresh cached labels and placeholders.
    LanguageChanged,
    /// A platform's session was rejected: offer to sign in again.
    SessionExpired(ProviderId),
    /// Velopack staged an update; exit cleanly so `Update.exe` can apply and relaunch.
    QuitForUpdate,
}

/// One connected music platform and the user's data on it.
pub struct Account {
    pub provider: Arc<dyn MusicProvider>,
    pub user: Option<UserProfile>,
    pub playlists: Vec<PlaylistSummary>,
    pub liked: HashSet<String>,
    pub saved_albums: Vec<AlbumSummary>,
    pub followed_artists: Vec<ArtistSummary>,
    /// A saved session is being verified on startup.
    pub restoring: bool,
    /// The platform rejected the session; the user was asked to sign in again.
    pub expired: bool,
}

impl Account {
    fn new(provider: Arc<dyn MusicProvider>) -> Self {
        Self {
            provider,
            user: None,
            playlists: Vec::new(),
            liked: HashSet::new(),
            saved_albums: Vec::new(),
            followed_artists: Vec::new(),
            restoring: false,
            expired: false,
        }
    }

    pub fn liked_playlist(&self) -> Option<&PlaylistSummary> {
        self.playlists.iter().find(|p| p.is_liked)
    }

    /// Playlist created by this user (cannot be subscribed to).
    pub fn owns_playlist(&self, id: &str) -> bool {
        let uid = self.user.as_ref().map(|u| u.id.as_str());
        self.playlists
            .iter()
            .any(|p| p.id == id && (p.is_liked || p.creator.as_ref().map(|c| c.id.as_str()) == uid))
    }

    pub fn has_playlist(&self, id: &str) -> bool {
        self.playlists.iter().any(|p| p.id == id)
    }

    pub fn has_album(&self, id: &str) -> bool {
        self.saved_albums.iter().any(|a| a.id == id)
    }

    pub fn follows(&self, id: &str) -> bool {
        self.followed_artists.iter().any(|a| a.id == id)
    }

    /// Playlists created by the user (excluding "liked") and ones they subscribed to.
    pub fn split_playlists(&self) -> (Vec<&PlaylistSummary>, Vec<&PlaylistSummary>) {
        let uid = self.user.as_ref().map(|u| u.id.as_str());
        self.playlists
            .iter()
            .filter(|p| !p.is_liked)
            .partition(|p| p.creator.as_ref().map(|c| c.id.as_str()) == uid)
    }
}

/// Why the current track is being (re)loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadKind {
    /// A new track: reset lyrics, qualities, comments.
    Fresh,
    /// Resuming a session-restored track at its saved position (metadata already loaded).
    Resume,
    /// Same track at another quality.
    QualitySwitch,
    /// Same track and quality with a fresh URL (the old one expired).
    Refresh,
}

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
    /// Spotify's official embed player (also in `backends`), reset on sign-in / sign-out.
    spotify_player: Arc<SpotifyPlayer>,
    active_backend: BackendKind,
    /// Stream behind the current generation (for expiry checks).
    current_stream: Option<StreamSource>,
    /// Whether the current track already got one fresh URL after expiring.
    stream_refreshed: bool,
    /// Pre-resolved stream URL & pre-buffered audio for the upcoming track.
    prefetched: Option<PrefetchedStream>,
    /// Upcoming `(track, quality)` whose `stream()` call is currently in flight.
    prefetching: Option<(TrackKey, Quality)>,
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
    /// Last background sync of the signed-in accounts' libraries.
    library_synced_at: Option<Instant>,

    pub local_folders: Vec<PathBuf>,
    pub local_track_count: usize,
    pub local_playlists: Vec<LocalPlaylist>,
    pub local_scanning: bool,
    pub local_enriching: bool,

    pub route: Route,
    back_stack: Vec<Route>,

    pub queue: PlayQueue,
    pub status: Status,
    pub lyrics: Load<Lyrics>,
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
        let spotify = Arc::new(SpotifyProvider::new());
        let spotify_dyn: Arc<dyn MusicProvider> = spotify.clone();
        let bilibili: Arc<dyn MusicProvider> = Arc::new(BilibiliProvider::new());
        let local = Arc::new(LocalProvider::with_db(db.clone()));
        let local_provider: Arc<dyn MusicProvider> = local.clone();
        accounts.insert(ProviderId::NetEase, Account::new(netease));
        accounts.insert(ProviderId::QqMusic, Account::new(qqmusic));
        accounts.insert(ProviderId::YouTubeMusic, Account::new(ytmusic));
        accounts.insert(ProviderId::Spotify, Account::new(spotify_dyn));
        accounts.insert(ProviderId::Bilibili, Account::new(bilibili));
        accounts.insert(ProviderId::Local, Account::new(local_provider));
        for (id, account) in &mut accounts {
            if account.provider.capabilities().requires_login
                && let Some(session) = storage::load::<String>(&session_file(*id))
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
        settings.language.apply();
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
        crate::theme::reapply(cx);
        let audio_cache = Arc::new(AudioCache::new(settings.audio_cache_mb));
        let engine: Arc<dyn PlaybackBackend> = Arc::new(Player::with_cache(audio_cache.clone()));
        engine.set_volume(settings.volume);
        settings.speed = settings
            .speed
            .clamp(mono_audio::MIN_SPEED, mono_audio::MAX_SPEED);
        engine.set_speed(settings.speed);
        if settings.output_device.is_some() {
            engine.set_output_device(settings.output_device.clone());
        }
        let spotify_player = Arc::new(SpotifyPlayer::new(Arc::new(move || spotify.web_cookies())));
        spotify_player.set_volume(settings.volume);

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
                        output_device: engine.status().output_device,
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
            backends: vec![engine, spotify_player.clone()],
            spotify_player,
            active_backend: BackendKind::Engine,
            current_stream: None,
            stream_refreshed: false,
            prefetched: None,
            prefetching: None,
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
            library_synced_at: None,
            local_folders,
            local_track_count,
            local_playlists,
            local_scanning: false,
            local_enriching: false,
            route: Route::Home,
            back_stack: Vec::new(),
            queue,
            status,
            lyrics: Load::Idle,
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
                log::warn!("{e:#}");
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

    // --------------------------------------------------------------- accounts

    /// Providers that have an implementation, in display order.
    pub fn available_providers(&self) -> Vec<ProviderId> {
        self.accounts.keys().copied().collect()
    }

    pub fn provider_caps(&self, id: ProviderId) -> ProviderCapabilities {
        self.accounts
            .get(&id)
            .map(|a| a.provider.capabilities())
            .unwrap_or_default()
    }

    pub fn account(&self, id: ProviderId) -> Option<&Account> {
        self.accounts.get(&id)
    }

    pub fn provider(&self, id: ProviderId) -> Option<Arc<dyn MusicProvider>> {
        self.accounts.get(&id).map(|a| a.provider.clone())
    }

    /// Logged-in online accounts, in display order (Local has its own sidebar group).
    pub fn signed_in(&self) -> Vec<(ProviderId, &Account)> {
        self.accounts
            .iter()
            .filter(|(_, a)| a.provider.capabilities().requires_login && a.user.is_some())
            .map(|(id, a)| (*id, a))
            .collect()
    }

    pub fn primary(&self) -> ProviderId {
        self.settings.primary
    }

    /// Platforms with data in the sidebar's per-platform entries: signed-in
    /// online accounts (primary first), then the local library.
    fn feed_platforms(&self) -> Vec<(ProviderId, &Account)> {
        let primary = self.primary();
        let mut platforms = self.signed_in();
        platforms.sort_by_key(|(pid, _)| *pid != primary);
        if let Some(local) = self.account(ProviderId::Local) {
            platforms.push((ProviderId::Local, local));
        }
        platforms
    }

    /// One route per platform for a per-platform entry (我喜欢的音乐 /
    /// 每日推荐), in display order. The page switches between them with
    /// platform pills; there is deliberately no merged "all" view.
    pub fn feed_routes(&self, feed: Feed) -> Vec<(ProviderId, Route)> {
        self.feed_platforms()
            .into_iter()
            .filter(|(pid, _)| self.provider_caps(*pid).has(feed.capability()))
            .filter_map(|(pid, a)| {
                let route = match feed {
                    Feed::Liked if pid == ProviderId::Local => (!a.liked.is_empty())
                        .then(|| Route::Playlist(pid, mono_provider_local::LOCAL_LIKED_ID.into())),
                    Feed::Liked => a
                        .liked_playlist()
                        .map(|p| Route::Playlist(pid, p.id.clone())),
                    Feed::Daily => Some(Route::Daily(pid)),
                    Feed::Radio if pid == ProviderId::Local => None,
                    Feed::Radio => Some(Route::Radio(pid)),
                };
                route.map(|r| (pid, r))
            })
            .collect()
    }

    /// Which per-platform entry a route belongs to, if any.
    pub fn feed_of(&self, route: &Route) -> Option<Feed> {
        [Feed::Liked, Feed::Daily, Feed::Radio]
            .into_iter()
            .find(|&f| self.feed_routes(f).iter().any(|(_, r)| r == route))
    }

    /// Where the sidebar entry leads: the platform last shown for it, else
    /// the first one.
    pub fn feed_entry(&self, feed: Feed) -> Option<Route> {
        let routes = self.feed_routes(feed);
        let last = self.feed_pick.get(&feed).copied();
        routes
            .iter()
            .find(|(pid, _)| Some(*pid) == last)
            .or(routes.first())
            .map(|(_, r)| r.clone())
    }

    /// Switch a per-platform page to another platform in place, like a tab:
    /// the back stack is left alone.
    pub fn switch_feed(&mut self, route: Route, cx: &mut Context<Self>) {
        if route == self.route {
            return;
        }
        self.route = route.clone();
        self.remember_feed(&route);
        self.open_route(&route, cx);
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    fn remember_feed(&mut self, route: &Route) {
        let pid = match route {
            Route::Playlist(pid, _) | Route::Daily(pid) | Route::Radio(pid) => *pid,
            _ => return,
        };
        if let Some(feed) = self.feed_of(route) {
            self.feed_pick.insert(feed, pid);
        }
    }

    pub fn primary_user(&self) -> Option<&UserProfile> {
        self.account(self.primary()).and_then(|a| a.user.as_ref())
    }

    fn restore_account(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        account.restoring = true;
        let p = account.provider.clone();
        self.io(
            cx,
            async move { p.current_user().await },
            move |this, res, cx| {
                if let Some(a) = this.accounts.get_mut(&id) {
                    a.restoring = false;
                }
                match res {
                    Ok(Some(user)) => this.on_user(id, user, cx),
                    Ok(None) => {
                        if let Some(a) = this.accounts.get_mut(&id) {
                            a.user = None;
                            a.playlists.clear();
                            a.liked.clear();
                            a.saved_albums.clear();
                            a.followed_artists.clear();
                        }
                        let _ = this.db.clear_provider_cache(id);
                    }
                    Err(e) if mono_core::is_session_expired(&e) => {
                        log::info!("{} session expired on startup: {e}", id.name());
                        this.mark_session_expired(id, cx);
                    }
                    Err(e) => cx.emit(AppEvent::Error(
                        t!("state.login_check_failed", provider = id.name(), error = e)
                            .into_owned(),
                    )),
                }
            },
        );
    }

    /// Raise the re-login prompt for accounts whose provider flagged its
    /// session as rejected.
    fn check_sessions(&mut self, cx: &mut Context<Self>) {
        let newly: Vec<ProviderId> = self
            .accounts
            .iter()
            .filter(|(_, a)| {
                !a.expired
                    && a.user.is_some()
                    && a.provider.session_health().is_some_and(|h| h.is_expired())
            })
            .map(|(id, _)| *id)
            .collect();
        for id in newly {
            log::info!("{} session rejected at runtime", id.name());
            self.mark_session_expired(id, cx);
        }
    }

    /// Keep the account and its cached library visible (other platforms and
    /// cached pages keep working) and ask once to sign in again.
    fn mark_session_expired(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        let Some(a) = self.accounts.get_mut(&id) else {
            return;
        };
        if a.expired {
            return;
        }
        a.expired = true;
        cx.emit(AppEvent::SessionExpired(id));
        cx.notify();
    }

    /// Renew every live session the platform can renew silently, and save
    /// the renewed cookies / keys.
    fn keep_sessions_alive(&mut self, cx: &mut Context<Self>) {
        let live: Vec<(ProviderId, Arc<dyn MusicProvider>)> = self
            .accounts
            .iter()
            .filter(|(_, a)| a.user.is_some() && !a.expired && a.provider.is_logged_in())
            .map(|(id, a)| (*id, a.provider.clone()))
            .collect();
        for (id, p) in live {
            self.io(
                cx,
                async move { p.keep_alive().await },
                move |this, res, cx| match res {
                    Ok(()) => this.persist_session(id),
                    Err(e) if mono_core::is_session_expired(&e) => {
                        this.mark_session_expired(id, cx)
                    }
                    Err(e) => log::warn!("{} keep-alive failed: {e}", id.name()),
                },
            );
        }
    }

    fn clear_session_expired(&mut self, id: ProviderId) {
        if let Some(a) = self.accounts.get_mut(&id) {
            a.expired = false;
            if let Some(h) = a.provider.session_health() {
                h.reset();
            }
        }
    }

    /// Called by the login dialog once the QR code was confirmed.
    pub fn on_login_confirmed(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        self.clear_session_expired(id);
        self.persist_session(id);
        if id == ProviderId::Spotify {
            self.spotify_player.reset();
        }
        let Some(p) = self.provider(id) else { return };
        self.io(
            cx,
            async move { p.current_user().await },
            move |this, res, cx| match res {
                Ok(Some(user)) => {
                    cx.emit(AppEvent::Notify(
                        t!(
                            "state.logged_in",
                            provider = id.name(),
                            user = user.nickname
                        )
                        .into_owned(),
                    ));
                    this.on_user(id, user, cx);
                }
                Ok(None) => cx.emit(AppEvent::Error(t!("state.login_no_account").into_owned())),
                Err(e) => cx.emit(AppEvent::Error(
                    t!("state.login_failed", error = e).into_owned(),
                )),
            },
        );
    }

    fn on_user(&mut self, id: ProviderId, user: UserProfile, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        let uid = user.id.clone();
        if id != ProviderId::Local {
            let _ = self.db.save_account_profile(id, &user);
        }
        account.user = Some(user);
        let p = account.provider.clone();
        self.persist_session(id);
        self.pages.retain(|r, _| {
            !matches!(
                r,
                Route::Daily(p)
                    | Route::Radio(p)
                    | Route::Playlist(p, _)
                    | Route::Album(p, _)
                    | Route::Artist(p, _)
                    if *p == id
            )
        });
        if matches!(self.chart_lists.get(&id), Some(Load::Failed(_))) {
            self.chart_lists.remove(&id);
        }
        self.chart_details
            .retain(|(p, _), v| *p != id || !matches!(v, Load::Failed(_)));
        if id == self.primary() {
            self.load_home(cx);
        } else if id == self.chart_provider {
            self.load_charts(id, true, cx);
        }

        let p2 = p.clone();
        let user_id = uid.clone();
        self.io(
            cx,
            async move { p2.user_playlists(&user_id).await },
            move |this, res, cx| match res {
                Ok(list) => {
                    if id != ProviderId::Local {
                        let _ = this.db.save_collection(id, "playlists", &list);
                    }
                    if let Some(a) = this.accounts.get_mut(&id) {
                        a.playlists = list;
                    }
                }
                Err(e) => cx.emit(AppEvent::Error(
                    t!("state.playlist_load_failed", error = e).into_owned(),
                )),
            },
        );
        let p2 = p.clone();
        self.io(
            cx,
            async move { p2.liked_track_ids(&uid).await },
            move |this, res, _| {
                if let (Ok(ids), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    if id != ProviderId::Local {
                        let _ = this.db.save_collection(id, "liked", &ids);
                    }
                    a.liked = ids.into_iter().collect();
                }
            },
        );
        self.reload_collections(id, p, cx);
        cx.notify();
    }

    fn reload_collections(
        &mut self,
        id: ProviderId,
        p: Arc<dyn MusicProvider>,
        cx: &mut Context<Self>,
    ) {
        let p2 = p.clone();
        self.io(
            cx,
            async move { p2.saved_albums().await },
            move |this, res, _| {
                if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    if id != ProviderId::Local {
                        let _ = this.db.save_collection(id, "saved_albums", &list);
                    }
                    a.saved_albums = list;
                }
            },
        );
        self.io(
            cx,
            async move { p.followed_artists().await },
            move |this, res, _| {
                if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    if id != ProviderId::Local {
                        let _ = this.db.save_collection(id, "followed_artists", &list);
                    }
                    a.followed_artists = list;
                }
            },
        );
    }

    fn reload_playlists(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.get(&id) else {
            return;
        };
        let (Some(p), Some(uid)) = (
            Some(account.provider.clone()),
            account.user.as_ref().map(|u| u.id.clone()),
        ) else {
            return;
        };
        self.io(
            cx,
            async move { p.user_playlists(&uid).await },
            move |this, res, _| {
                if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    if id != ProviderId::Local {
                        let _ = this.db.save_collection(id, "playlists", &list);
                    }
                    a.playlists = list;
                }
            },
        );
    }

    // ------------------------------------------------------------ collecting

    /// Collect / un-collect the playlist, album or artist a page shows.
    /// Optimistic: the button flips immediately and rolls back on failure.
    pub fn toggle_collect(&mut self, route: &Route, page: &TrackPage, cx: &mut Context<Self>) {
        let (pid, id) = match route {
            Route::Playlist(p, id) | Route::Album(p, id) | Route::Artist(p, id) => (*p, id.clone()),
            _ => return,
        };
        let Some(account) = self.accounts.get_mut(&pid).filter(|a| a.user.is_some()) else {
            cx.emit(AppEvent::Error(
                t!("state.login_required_provider", provider = pid.name()).into_owned(),
            ));
            return;
        };
        let p = account.provider.clone();
        let route_kind = route.clone();
        let (on, verb_on, verb_off) = match route {
            Route::Playlist(..) => {
                let on = !account.has_playlist(&id);
                if on {
                    account.playlists.push(PlaylistSummary {
                        id: id.clone(),
                        name: page.title.raw().unwrap_or_default().to_string(),
                        cover_url: page.cover_url.clone(),
                        play_count: 0,
                        track_count: page.tracks.len() as u64,
                        creator: None,
                        is_liked: false,
                    });
                } else {
                    account.playlists.retain(|x| x.id != id);
                }
                (on, t!("state.playlist_saved"), t!("state.playlist_unsaved"))
            }
            Route::Album(..) => {
                let on = !account.has_album(&id);
                if on {
                    account.saved_albums.insert(
                        0,
                        AlbumSummary {
                            id: id.clone(),
                            name: page.title.raw().unwrap_or_default().to_string(),
                            cover_url: page.cover_url.clone(),
                            artist_name: page
                                .tracks
                                .first()
                                .map(|t| t.artist_names())
                                .unwrap_or_default(),
                            track_count: page.tracks.len() as u64,
                        },
                    );
                } else {
                    account.saved_albums.retain(|x| x.id != id);
                }
                (on, t!("state.album_saved"), t!("state.unsaved"))
            }
            _ => {
                let on = !account.follows(&id);
                if on {
                    account.followed_artists.insert(
                        0,
                        ArtistSummary {
                            id: id.clone(),
                            name: page.title.raw().unwrap_or_default().to_string(),
                            avatar_url: page.cover_url.clone(),
                            album_count: 0,
                            description: None,
                        },
                    );
                } else {
                    account.followed_artists.retain(|x| x.id != id);
                }
                (
                    on,
                    t!("state.artist_followed"),
                    t!("state.artist_unfollowed"),
                )
            }
        };
        cx.notify();

        let call_id = id.clone();
        self.io(
            cx,
            async move {
                match route_kind {
                    Route::Playlist(..) => p.set_playlist_subscribed(&call_id, on).await,
                    Route::Album(..) => p.set_album_saved(&call_id, on).await,
                    _ => p.set_artist_followed(&call_id, on).await,
                }
            },
            {
                let route = route.clone();
                move |this, res, cx| match res {
                    Ok(()) => {
                        cx.emit(AppEvent::Notify(
                            (if on { verb_on } else { verb_off }).into(),
                        ));
                        // Refresh from the server so counts / covers are exact.
                        match route {
                            Route::Playlist(..) => this.reload_playlists(pid, cx),
                            _ => {
                                if let Some(p) = this.provider(pid) {
                                    this.reload_collections(pid, p, cx);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        cx.emit(AppEvent::Error(
                            t!("state.action_failed", error = e).into_owned(),
                        ));
                        match route {
                            Route::Playlist(..) => this.reload_playlists(pid, cx),
                            _ => {
                                if let Some(p) = this.provider(pid) {
                                    this.reload_collections(pid, p, cx);
                                }
                            }
                        }
                    }
                }
            },
        );
    }

    pub fn logout(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        account.provider.logout();
        account.user = None;
        account.expired = false;
        if let Some(h) = account.provider.session_health() {
            h.reset();
        }
        if id == ProviderId::Spotify {
            self.spotify_player.reset();
        }
        account.playlists.clear();
        account.liked.clear();
        account.saved_albums.clear();
        account.followed_artists.clear();
        storage::remove(&session_file(id));
        let _ = self.db.clear_provider_cache(id);
        self.pages.clear();
        // Leave pages that belong to the signed-out account.
        let stale = |r: &Route| {
            matches!(
                r,
                Route::Daily(p) | Route::Radio(p) | Route::Playlist(p, _) if *p == id
            )
        };
        self.searches.clear();
        self.suggestions.clear();
        if self.library_source == Some(id) {
            self.library_source = None;
        }
        self.back_stack.retain(|r| !stale(r));
        if stale(&self.route) {
            self.route = Route::Home;
            cx.emit(AppEvent::Navigated);
        }
        if id == self.primary() {
            self.load_home(cx);
        }
        cx.emit(AppEvent::Notify(
            t!("state.logged_out", provider = id.name()).into_owned(),
        ));
        cx.notify();
    }

    fn persist_session(&self, id: ProviderId) {
        if let Some(s) = self
            .accounts
            .get(&id)
            .and_then(|a| a.provider.export_session())
        {
            let _ = storage::save(&session_file(id), &s);
        }
    }

    fn save_settings(&self) {
        let _ = self.db.kv_set(SETTINGS_KV_KEY, &self.settings);
    }

    /// Save or clear the current track's resume position according to rule B:
    /// remember positions >= 5s and < 95% (and > 3s before end); clear otherwise.
    fn record_current_position(&mut self) {
        let Some(track) = self.queue.current() else {
            return;
        };
        let key = track.key.clone();
        let pos_ms = self.status.position.as_millis() as u64;
        let dur_ms = (self.status.duration.as_millis() as u64).max(track.duration_ms);
        let finished = dur_ms > 0
            && (pos_ms.saturating_mul(100) >= dur_ms.saturating_mul(RESUME_DONE_PERCENT)
                || dur_ms.saturating_sub(pos_ms) <= 3_000);
        if pos_ms < RESUME_MIN_MS || finished {
            if self.track_positions.remove(&key).is_some() {
                let _ = self.db.clear_track_position(key.provider, &key.id);
            }
        } else {
            self.track_positions.insert(key.clone(), (pos_ms, dur_ms));
            let _ = self
                .db
                .save_track_position(key.provider, &key.id, pos_ms, dur_ms);
        }
    }

    fn clear_current_position(&mut self) {
        let Some(track) = self.queue.current() else {
            return;
        };
        let key = track.key.clone();
        if self.track_positions.remove(&key).is_some() {
            let _ = self.db.clear_track_position(key.provider, &key.id);
        }
    }

    fn saved_resume_position(&self, track: &Track) -> Duration {
        let Some(&(pos_ms, saved_dur)) = self.track_positions.get(&track.key) else {
            return Duration::ZERO;
        };
        let dur_ms = saved_dur.max(track.duration_ms);
        if pos_ms < RESUME_MIN_MS {
            return Duration::ZERO;
        }
        if dur_ms > 0
            && (pos_ms.saturating_mul(100) >= dur_ms.saturating_mul(RESUME_DONE_PERCENT)
                || dur_ms.saturating_sub(pos_ms) <= 3_000)
        {
            return Duration::ZERO;
        }
        Duration::from_millis(pos_ms)
    }

    /// Saved listening progress for `key` as an integer percentage `1..=94`,
    /// when the track has an unfinished resume point.
    pub fn track_progress_pct(&self, key: &TrackKey) -> Option<u8> {
        let &(pos_ms, dur_ms) = self.track_positions.get(key)?;
        if pos_ms < RESUME_MIN_MS || dur_ms == 0 {
            return None;
        }
        let pct = (pos_ms.saturating_mul(100) / dur_ms).min(100);
        if pct == 0 || pct >= RESUME_DONE_PERCENT {
            None
        } else {
            Some(pct as u8)
        }
    }

    /// Persist both the full playback queue and progress (call when queue
    /// contents, order, cursor, or mode change).
    fn save_playback_queue(&mut self) {
        self.last_playback_save = Instant::now();
        self.queue_dirty = false;
        if self.queue.is_empty() {
            let _ = self.db.clear_playback();
            return;
        }
        self.record_current_position();
        let pos_ms = self.status.position.as_millis() as u64;
        let dur_ms = self.status.duration.as_millis() as u64;
        let _ = self.db.save_playback_full(&self.queue, pos_ms, dur_ms);
    }

    /// Persist playback progress so restarting resumes right where the listener
    /// left off. Uses a fast single-row SQLite update unless the queue changed.
    pub fn save_playback(&mut self) {
        self.last_playback_save = Instant::now();
        if self.queue.is_empty() {
            self.queue_dirty = false;
            let _ = self.db.clear_playback();
            return;
        }
        if self.queue_dirty {
            self.save_playback_queue();
            return;
        }
        self.record_current_position();
        let pos_ms = self.status.position.as_millis() as u64;
        let dur_ms = self.status.duration.as_millis() as u64;
        if !self
            .db
            .save_playback_position(pos_ms, dur_ms)
            .unwrap_or(false)
        {
            self.save_playback_queue();
        }
    }

    /// Save playback state and cleanly stop playback backends (including the
    /// hidden Spotify WebView2 host) right before the process exits.
    pub fn prepare_for_quit(&mut self) {
        self.save_playback();
        for backend in &self.backends {
            backend.pause();
        }
        self.spotify_player.shutdown();
    }

    pub fn set_update_channel(
        &mut self,
        channel: crate::updater::UpdateChannel,
        cx: &mut Context<Self>,
    ) {
        if self.settings.update_channel == channel {
            return;
        }
        self.settings.update_channel = channel;
        self.save_settings();
        if !self.update.status.is_busy() {
            self.update.status = crate::updater::UpdateStatus::Idle;
        }
        cx.notify();
    }

    pub fn set_auto_check_updates(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.settings.auto_check_updates == enabled {
            return;
        }
        self.settings.auto_check_updates = enabled;
        self.save_settings();
        cx.notify();
    }

    pub fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        use crate::updater::{CheckOutcome, UpdateStatus};

        if self.update.status.is_busy() {
            return;
        }
        let installed = self.update.installed;
        let pref = self.settings.update_channel;
        let installed_channel = self.update.installed_channel.clone();
        self.update.status = UpdateStatus::Checking;
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            crate::updater::check_blocking(installed, pref, installed_channel.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.update.last_checked_at = Some(Instant::now());
                match result {
                    Ok(CheckOutcome::UpToDate) => {
                        this.update.status = UpdateStatus::UpToDate;
                        if manual {
                            cx.emit(AppEvent::Notify(
                                t!("updater.up_to_date_toast").into_owned(),
                            ));
                        }
                    }
                    Ok(CheckOutcome::Available {
                        version,
                        notes,
                        info,
                    }) => {
                        let ver_toast = version.clone();
                        this.update.status = UpdateStatus::Available {
                            version,
                            notes,
                            info,
                        };
                        cx.emit(AppEvent::Notify(
                            t!("updater.available_toast", version = ver_toast).into_owned(),
                        ));
                    }
                    Ok(CheckOutcome::ManualAvailable {
                        version,
                        notes,
                        release_url,
                    }) => {
                        let ver_toast = version.clone();
                        this.update.status = UpdateStatus::ManualAvailable {
                            version,
                            notes,
                            release_url,
                        };
                        if manual {
                            cx.emit(AppEvent::Notify(
                                t!("updater.available_toast", version = ver_toast).into_owned(),
                            ));
                        }
                    }
                    Err(err) => {
                        log::warn!("updater: check failed: {err}");
                        this.update.status = UpdateStatus::Error(err.clone());
                        if manual {
                            cx.emit(AppEvent::Error(
                                t!("updater.check_failed", error = err).into_owned(),
                            ));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn download_update(&mut self, cx: &mut Context<Self>) {
        use crate::updater::UpdateStatus;
        use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

        let (version, notes, info) = match &self.update.status {
            UpdateStatus::Available {
                version,
                notes,
                info,
            } => (version.clone(), notes.clone(), info.clone()),
            _ => return,
        };

        let pref = self.settings.update_channel;
        let installed_channel = self.update.installed_channel.clone();
        self.update.status = UpdateStatus::Downloading {
            version: version.clone(),
            progress: 0,
            notes: notes.clone(),
        };
        cx.notify();

        let pct_atomic = Arc::new(AtomicU8::new(0));
        let done_flag = Arc::new(AtomicBool::new(false));
        let pct_writer = pct_atomic.clone();
        let done_writer = done_flag.clone();

        let download_task = cx.background_executor().spawn(async move {
            let res = crate::updater::download_blocking(
                pref,
                installed_channel.as_deref(),
                &info,
                move |p| {
                    pct_writer.store(p, Ordering::Relaxed);
                },
            );
            done_writer.store(true, Ordering::Release);
            res
        });

        let pct_reader = pct_atomic;
        let done_reader = done_flag;
        cx.spawn(async move |this, cx| {
            let mut last_seen = 0u8;
            while !done_reader.load(Ordering::Acquire) {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let cur = pct_reader.load(Ordering::Relaxed);
                if cur != last_seen {
                    last_seen = cur;
                    let _ = this.update(cx, |this, cx| {
                        if let UpdateStatus::Downloading { progress, .. } = &mut this.update.status
                        {
                            *progress = cur;
                            cx.notify();
                        }
                    });
                }
            }

            let result = download_task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(asset) => {
                        let ver_toast = version.clone();
                        this.update.status = UpdateStatus::ReadyToRestart {
                            version,
                            notes,
                            asset,
                        };
                        cx.emit(AppEvent::Notify(
                            t!("updater.ready_toast", version = ver_toast).into_owned(),
                        ));
                    }
                    Err(err) => {
                        log::warn!("updater: download failed: {err}");
                        this.update.status = UpdateStatus::Error(err.clone());
                        cx.emit(AppEvent::Error(
                            t!("updater.download_failed", error = err).into_owned(),
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn apply_update_and_restart(&mut self, cx: &mut Context<Self>) {
        use crate::updater::UpdateStatus;

        let (version, asset) = match &self.update.status {
            UpdateStatus::ReadyToRestart { version, asset, .. } => (version.clone(), asset.clone()),
            _ => return,
        };

        self.update.status = UpdateStatus::Applying {
            version: version.clone(),
        };
        cx.notify();

        match crate::updater::stage_apply_and_restart(&asset) {
            Ok(()) => {
                cx.emit(AppEvent::QuitForUpdate);
            }
            Err(err) => {
                log::error!("updater: failed to stage restart apply: {err}");
                self.update.status = UpdateStatus::Error(err.clone());
                cx.emit(AppEvent::Error(
                    t!("updater.apply_failed", error = err).into_owned(),
                ));
                cx.notify();
            }
        }
    }

    pub fn set_close_to_tray(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.settings.close_to_tray == enabled {
            return;
        }
        self.settings.close_to_tray = enabled;
        self.save_settings();
        cx.notify();
    }

    pub fn set_global_hotkeys(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.settings.global_hotkeys == enabled {
            return;
        }
        self.settings.global_hotkeys = enabled;
        self.save_settings();
        cx.notify();
    }

    pub fn audio_cache_stats(&self) -> CacheStats {
        self.audio_cache.stats()
    }

    pub fn set_audio_cache_mb(&mut self, mb: u64, cx: &mut Context<Self>) {
        if self.settings.audio_cache_mb == mb {
            return;
        }
        self.settings.audio_cache_mb = mb;
        self.audio_cache
            .set_max_bytes(mb.saturating_mul(1024 * 1024));
        self.save_settings();
        cx.notify();
    }

    pub fn clear_audio_cache(&mut self, cx: &mut Context<Self>) {
        match self.audio_cache.clear() {
            Ok(()) => cx.emit(AppEvent::Notify(t!("state.cache_cleared").into_owned())),
            Err(e) => cx.emit(AppEvent::Error(
                t!("state.cache_clear_failed", error = e).into_owned(),
            )),
        }
        cx.notify();
    }

    pub fn adjust_volume(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_volume(self.settings.volume + delta, cx);
    }

    /// User-owned, non-liked playlists for `pid` (for the "收藏到歌单" menu).
    pub fn owned_playlists(&self, pid: ProviderId) -> Vec<PlaylistSummary> {
        let Some(account) = self.accounts.get(&pid) else {
            return Vec::new();
        };
        if pid == ProviderId::Local {
            return account
                .playlists
                .iter()
                .filter(|p| !p.is_liked)
                .cloned()
                .collect();
        }
        if account.user.is_none() {
            return Vec::new();
        }
        let (mine, _) = account.split_playlists();
        mine.into_iter().cloned().collect()
    }

    pub fn create_playlist(
        &mut self,
        pid: ProviderId,
        name: String,
        initial_track: Option<Track>,
        cx: &mut Context<Self>,
    ) -> bool {
        let name = name.trim().to_string();
        if name.is_empty() {
            cx.emit(AppEvent::Error(
                t!("state.playlist_name_empty").into_owned(),
            ));
            return false;
        }
        if !self.provider_caps(pid).has(Capability::PlaylistWrite) {
            cx.emit(AppEvent::Error(
                t!("state.create_playlist_unsupported", provider = pid.name()).into_owned(),
            ));
            return false;
        }
        let requires_login = self.provider_caps(pid).requires_login;
        if requires_login && self.account(pid).is_none_or(|a| a.user.is_none()) {
            cx.emit(AppEvent::Error(
                t!("state.login_required_provider", provider = pid.name()).into_owned(),
            ));
            return false;
        }
        if pid == ProviderId::Local {
            match self.local.create_playlist(&name) {
                Ok(pl) => {
                    self.sync_local_account(cx);
                    if let Some(track) = initial_track {
                        self.add_track_to_playlist(pid, pl.id, track, cx);
                    } else {
                        cx.emit(AppEvent::Notify(
                            t!("state.playlist_created", name = pl.name).into_owned(),
                        ));
                    }
                    cx.notify();
                    return true;
                }
                Err(e) => {
                    cx.emit(AppEvent::Error(
                        t!("state.create_failed", error = e).into_owned(),
                    ));
                    return false;
                }
            }
        }

        let Some(p) = self.provider(pid) else {
            return false;
        };
        let display_name = name.clone();
        self.io(
            cx,
            async move { p.create_playlist(&name).await },
            move |this, res, cx| match res {
                Ok(created) => {
                    let pl_id = created.id.clone();
                    if let Some(acc) = this.accounts.get_mut(&pid)
                        && !pl_id.is_empty()
                        && !acc.playlists.iter().any(|x| x.id == pl_id)
                    {
                        acc.playlists.push(created.clone());
                    }
                    this.reload_playlists(pid, cx);
                    if let Some(track) = initial_track
                        && !pl_id.is_empty()
                    {
                        this.add_track_to_playlist(pid, pl_id, track, cx);
                    } else {
                        cx.emit(AppEvent::Notify(
                            t!("state.playlist_created", name = display_name).into_owned(),
                        ));
                    }
                }
                Err(e) => cx.emit(AppEvent::Error(
                    t!("state.create_playlist_failed", error = e).into_owned(),
                )),
            },
        );
        true
    }

    pub fn add_track_to_playlist(
        &mut self,
        pid: ProviderId,
        playlist_id: String,
        track: Track,
        cx: &mut Context<Self>,
    ) {
        if !self.provider_caps(pid).has(Capability::PlaylistWrite) {
            return;
        }
        let requires_login = self.provider_caps(pid).requires_login;
        if requires_login && self.account(pid).is_none_or(|a| a.user.is_none()) {
            cx.emit(AppEvent::Error(
                t!("state.login_required_provider", provider = pid.name()).into_owned(),
            ));
            return;
        }
        if pid == ProviderId::Local {
            self.add_track_to_local_playlist(&playlist_id, track.id(), cx);
            return;
        }
        let Some(p) = self.provider(pid) else {
            return;
        };
        let pl_name = self
            .accounts
            .get(&pid)
            .and_then(|a| a.playlists.iter().find(|pl| pl.id == playlist_id))
            .map(|pl| pl.name.clone());
        let tid = track.id().to_string();
        let pl_id = playlist_id.clone();
        self.io(
            cx,
            async move { p.add_to_playlist(&pl_id, &tid).await },
            move |this, res, cx| match res {
                Ok(()) => {
                    let route = Route::Playlist(pid, playlist_id.clone());
                    this.pages.remove(&route);
                    if let Some((_, cache_key)) = route_cache_key(&route) {
                        let _ = this.db.remove_page(&cache_key);
                    }
                    if this.route == route {
                        this.ensure_loaded(&route, true, cx);
                    }
                    this.reload_playlists(pid, cx);
                    let msg = match &pl_name {
                        Some(name) => t!("state.added_to_playlist", name = name).into_owned(),
                        None => t!("state.added_to_playlist_generic").into_owned(),
                    };
                    cx.emit(AppEvent::Notify(msg));
                }
                Err(e) => cx.emit(AppEvent::Error(
                    t!("state.add_failed", error = e).into_owned(),
                )),
            },
        );
    }

    pub fn remove_track_from_playlist(
        &mut self,
        pid: ProviderId,
        playlist_id: String,
        track_id: String,
        cx: &mut Context<Self>,
    ) {
        if !self.provider_caps(pid).has(Capability::PlaylistWrite) {
            return;
        }
        if pid == ProviderId::Local {
            self.remove_track_from_local_playlist(&playlist_id, &track_id, cx);
            return;
        }
        let Some(p) = self.provider(pid) else {
            return;
        };
        let route = Route::Playlist(pid, playlist_id.clone());
        // Optimistically remove from the open page.
        if let Some(Load::Ready(page)) = self.pages.get_mut(&route) {
            let mut tracks = (*page.tracks).clone();
            tracks.retain(|t| t.id() != track_id);
            page.tracks = Arc::new(tracks);
        }
        cx.notify();

        let pl_id = playlist_id.clone();
        let tid = track_id.clone();
        self.io(
            cx,
            async move { p.remove_from_playlist(&pl_id, &tid).await },
            move |this, res, cx| match res {
                Ok(()) => {
                    if let Some(Load::Ready(page)) = this.pages.get(&route)
                        && let Some((p, cache_key)) = route_cache_key(&route)
                    {
                        let _ = this
                            .db
                            .save_page(&cache_key, p, &CachedTrackPage::from(page));
                    }
                    this.reload_playlists(pid, cx);
                    cx.emit(AppEvent::Notify(
                        t!("state.removed_from_playlist").into_owned(),
                    ));
                }
                Err(e) => {
                    this.ensure_loaded(&route, true, cx);
                    cx.emit(AppEvent::Error(
                        t!("state.remove_failed", error = e).into_owned(),
                    ));
                }
            },
        );
    }

    // ------------------------------------------------------------- navigation

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        self.show_lyrics = false;
        if route == self.route {
            cx.notify();
            return;
        }
        if matches!(route, Route::Search(_)) {
            self.search_kind = SearchKind::Tracks;
        }
        if matches!(route, Route::Artist(..)) {
            self.artist_tab = ArtistTab::Songs;
        }
        if matches!(
            route,
            Route::Playlists | Route::SavedAlbums | Route::FollowedArtists
        ) {
            self.library_source = None;
        }
        self.remember_feed(&route);
        let prev = std::mem::replace(&mut self.route, route.clone());
        self.back_stack.push(prev);
        if self.back_stack.len() > 50 {
            self.back_stack.remove(0);
        }
        self.open_route(&route, cx);
        self.prefetch_artist_albums(cx);
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    /// Load a route being shown, refreshing stale data in the background so
    /// changes made on other devices / clients appear without a restart.
    fn open_route(&mut self, route: &Route, cx: &mut Context<Self>) {
        match route {
            Route::Playlists | Route::SavedAlbums | Route::FollowedArtists => {
                self.sync_library(false, cx);
            }
            Route::Charts => {
                self.load_charts(self.chart_provider, false, cx);
            }
            Route::Playlist(..)
            | Route::Album(..)
            | Route::Artist(..)
            | Route::Daily(_)
            | Route::Radio(_) => {
                let stale = matches!(self.pages.get(route), Some(Load::Ready(_)))
                    && self
                        .page_loaded_at
                        .get(route)
                        .is_none_or(|t| t.elapsed() > PAGE_FRESH);
                // The liked list and the user's own playlists also refresh the
                // library (likes, track counts, covers).
                if let Route::Playlist(pid, id) = route
                    && self.account(*pid).is_some_and(|a| a.has_playlist(id))
                {
                    self.sync_library(false, cx);
                }
                self.ensure_loaded(route, stale, cx);
            }
            _ => self.ensure_loaded(route, false, cx),
        }
    }

    /// Re-fetch playlists, liked tracks, saved albums and followed artists for
    /// every signed-in account. Throttled unless `force`.
    pub fn sync_library(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force
            && self
                .library_synced_at
                .is_some_and(|t| t.elapsed() < LIBRARY_SYNC_GAP)
        {
            return;
        }
        self.library_synced_at = Some(Instant::now());
        let ids: Vec<ProviderId> = self.signed_in().into_iter().map(|(id, _)| id).collect();
        for id in ids {
            self.reload_playlists(id, cx);
            self.reload_liked(id, cx);
            if let Some(p) = self.provider(id) {
                self.reload_collections(id, p, cx);
            }
        }
        if force {
            self.sync_local_account(cx);
        }
    }

    /// Called when the window regains focus: catch up with changes made in
    /// other clients while Mono was in the background.
    pub fn on_window_activated(&mut self, cx: &mut Context<Self>) {
        self.sync_library(false, cx);
        let route = self.route.clone();
        if matches!(route, Route::Playlist(..)) {
            self.open_route(&route, cx);
        }
    }

    fn reload_liked(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.get(&id) else {
            return;
        };
        let Some(uid) = account.user.as_ref().map(|u| u.id.clone()) else {
            return;
        };
        if !account.provider.capabilities().has(Capability::LikedTracks) {
            return;
        }
        let p = account.provider.clone();
        self.io(
            cx,
            async move { p.liked_track_ids(&uid).await },
            move |this, res, _| {
                if let (Ok(ids), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    if id != ProviderId::Local {
                        let _ = this.db.save_collection(id, "liked", &ids);
                    }
                    a.liked = ids.into_iter().collect();
                }
            },
        );
    }

    // ---------------------------------------------------------------- library

    /// Platforms shown on the merged library pages: signed-in accounts
    /// (primary first) and the local library, filtered by `cap`.
    pub fn library_providers(&self, cap: Capability) -> Vec<ProviderId> {
        let primary = self.primary();
        let mut out: Vec<ProviderId> = self
            .signed_in()
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| self.provider_caps(*id).has(cap))
            .collect();
        out.sort_by_key(|id| *id != primary);
        if self.provider_caps(ProviderId::Local).has(cap) {
            out.push(ProviderId::Local);
        }
        out
    }

    /// Playlists on the merged 歌单 page for `tab`, across every platform.
    pub fn library_playlists(&self, tab: PlaylistTab) -> Vec<(ProviderId, PlaylistSummary)> {
        let mut out = Vec::new();
        for pid in self.library_providers(Capability::UserPlaylists) {
            let Some(a) = self.account(pid) else { continue };
            if pid == ProviderId::Local {
                if tab == PlaylistTab::Created {
                    let mut list: Vec<PlaylistSummary> = a
                        .playlists
                        .iter()
                        .filter(|p| !p.is_liked)
                        .cloned()
                        .collect();
                    if list.is_empty() {
                        list = self
                            .local_playlists
                            .iter()
                            .map(|p| PlaylistSummary {
                                id: p.id.clone(),
                                name: p.name.clone(),
                                cover_url: None,
                                play_count: 0,
                                track_count: p.track_ids.len() as u64,
                                creator: None,
                                is_liked: false,
                            })
                            .collect();
                    }
                    out.extend(list.into_iter().map(|p| (pid, p)));
                }
                continue;
            }
            let (mine, theirs) = a.split_playlists();
            let list = match tab {
                PlaylistTab::Created => mine,
                PlaylistTab::Collected => theirs,
            };
            out.extend(list.into_iter().cloned().map(|p| (pid, p)));
        }
        out
    }

    pub fn library_albums(&self) -> Vec<(ProviderId, AlbumSummary)> {
        self.library_providers(Capability::SavedAlbums)
            .into_iter()
            .filter_map(|pid| self.account(pid).map(|a| (pid, a)))
            .flat_map(|(pid, a)| a.saved_albums.iter().cloned().map(move |x| (pid, x)))
            .collect()
    }

    pub fn library_artists(&self) -> Vec<(ProviderId, ArtistSummary)> {
        self.library_providers(Capability::FollowedArtists)
            .into_iter()
            .filter_map(|pid| self.account(pid).map(|a| (pid, a)))
            .flat_map(|(pid, a)| a.followed_artists.iter().cloned().map(move |x| (pid, x)))
            .collect()
    }

    /// Platforms the user can create a playlist on right now.
    pub fn playlist_creators(&self) -> Vec<ProviderId> {
        self.library_providers(Capability::PlaylistWrite)
    }

    pub fn set_playlist_tab(&mut self, tab: PlaylistTab, cx: &mut Context<Self>) {
        self.playlist_tab = tab;
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    pub fn set_library_source(&mut self, source: Option<ProviderId>, cx: &mut Context<Self>) {
        self.library_source = source;
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    pub fn can_go_back(&self) -> bool {
        !self.back_stack.is_empty()
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = self.back_stack.pop() {
            self.route = r.clone();
            self.show_lyrics = false;
            self.open_route(&r, cx);
            cx.emit(AppEvent::Navigated);
            cx.notify();
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let route = self.route.clone();
        match route {
            Route::Home => self.load_home(cx),
            Route::Charts => self.refresh_active_chart(cx),
            Route::Playlists | Route::SavedAlbums | Route::FollowedArtists => {
                self.sync_library(true, cx);
            }
            r => self.ensure_loaded(&r, true, cx),
        }
    }

    pub fn page(&self, route: &Route) -> Load<TrackPage> {
        if route == &Route::Recent {
            return Load::Ready(TrackPage {
                title: PageTitle::Recent,
                subtitle: PageSubtitle::Recent {
                    count: self.recent.len(),
                },
                cover_url: self.recent.first().and_then(|t| t.album.cover_url.clone()),
                is_liked_list: false,
                round_cover: false,
                tracks: Arc::new(self.recent.clone()),
            });
        }
        self.pages.get(route).cloned().unwrap_or(Load::Idle)
    }

    pub fn clear_recent(&mut self, cx: &mut Context<Self>) {
        self.recent.clear();
        let _ = self.db.clear_play_history();
        cx.notify();
    }

    fn record_recent(&mut self, track: &Track) {
        self.recent.retain(|t| t.key != track.key);
        self.recent.insert(0, track.clone());
        self.recent.truncate(RECENT_DISPLAY_LIMIT);
        let _ = self.db.record_play(track);
    }

    // ----------------------------------------------------------- artist tabs

    pub fn artist_albums(&self, pid: ProviderId, id: &str) -> Load<Vec<AlbumSummary>> {
        self.artist_albums
            .get(&(pid, id.to_string()))
            .cloned()
            .unwrap_or(Load::Idle)
    }

    pub fn can_load_more_artist(&self, pid: ProviderId, id: &str) -> bool {
        if pid != ProviderId::Bilibili {
            return false;
        }
        let key = (pid, id.to_string());
        if self.artist_exhausted.contains(&key) {
            return false;
        }
        let route = Route::Artist(pid, id.to_string());
        match self.pages.get(&route) {
            Some(Load::Ready(page)) => match page.subtitle {
                PageSubtitle::Artist { albums, .. } => {
                    !page.tracks.is_empty() && (page.tracks.len() as u64) < albums
                }
                _ => false,
            },
            _ => false,
        }
    }

    pub fn is_loading_more_artist(&self, pid: ProviderId, id: &str) -> bool {
        self.artist_loading_more.contains(&(pid, id.to_string()))
    }

    pub fn load_more_artist_tracks(
        &mut self,
        pid: ProviderId,
        id: String,
        cx: &mut Context<Self>,
    ) {
        if !self.can_load_more_artist(pid, &id) {
            return;
        }
        let key = (pid, id.clone());
        if !self.artist_loading_more.insert(key.clone()) {
            return;
        }
        let route = Route::Artist(pid, id.clone());
        let offset = match self.pages.get(&route) {
            Some(Load::Ready(p)) => p.tracks.len() as u32,
            _ => {
                self.artist_loading_more.remove(&key);
                return;
            }
        };
        let Some(p) = self.provider(pid) else {
            self.artist_loading_more.remove(&key);
            return;
        };
        cx.notify();
        self.io(
            cx,
            async move { p.artist_tracks(&id, offset, 50).await },
            move |this, res, cx| {
                this.artist_loading_more.remove(&key);
                match res {
                    Ok(more) => {
                        let mut added = 0usize;
                        if let Some(Load::Ready(page)) = this.pages.get_mut(&route) {
                            let mut tracks = (*page.tracks).clone();
                            for t in more {
                                if !tracks.iter().any(|old| old.key == t.key) {
                                    tracks.push(t);
                                    added += 1;
                                }
                            }
                            if added > 0 {
                                let new_count = tracks.len();
                                page.tracks = Arc::new(tracks);
                                if let PageSubtitle::Artist { count, .. } = &mut page.subtitle {
                                    *count = new_count;
                                }
                                if let Some((cp, ck)) = route_cache_key(&route) {
                                    let _ = this.db.save_page(
                                        &ck,
                                        cp,
                                        &CachedTrackPage::from(page as &TrackPage),
                                    );
                                }
                            }
                        }
                        if added == 0 {
                            this.artist_exhausted.insert(key);
                        }
                    }
                    Err(e) if is_unsupported(&e) => {
                        this.artist_exhausted.insert(key);
                    }
                    Err(e) => {
                        cx.emit(AppEvent::Error(e.to_string()));
                    }
                }
            },
        );
    }

    pub fn set_artist_tab(&mut self, tab: ArtistTab, cx: &mut Context<Self>) {
        self.artist_tab = tab;
        self.prefetch_artist_albums(cx);
        cx.notify();
    }

    /// Load the current artist's albums (also used to show the tab count).
    fn prefetch_artist_albums(&mut self, cx: &mut Context<Self>) {
        if let Route::Artist(pid, id) = self.route.clone() {
            let key = (pid, id.clone());
            if !matches!(
                self.artist_albums.get(&key),
                Some(Load::Ready(_) | Load::Loading)
            ) && let Some(p) = self.provider(pid)
            {
                self.artist_albums.insert(key.clone(), Load::Loading);
                self.io(
                    cx,
                    async move { p.artist_albums(&id).await },
                    move |this, res, _| {
                        this.artist_albums.insert(
                            key,
                            match res {
                                Ok(list) => Load::Ready(list),
                                Err(e) => Load::Failed(e.to_string()),
                            },
                        );
                    },
                );
            }
        }
    }

    // -------------------------------------------------------------- comments

    /// Comments live on the now-playing page: open it on the 评论 tab, or
    /// close it when that is already what is showing.
    pub fn toggle_comments(&mut self, cx: &mut Context<Self>) {
        if self.current_track().is_none() {
            return;
        }
        if self.show_lyrics && self.now_tab == NowTab::Comments {
            self.show_lyrics = false;
        } else {
            self.show_lyrics = true;
            self.now_tab = NowTab::Comments;
            self.show_queue = false;
        }
        cx.notify();
    }

    pub fn set_now_tab(&mut self, tab: NowTab, cx: &mut Context<Self>) {
        self.now_tab = tab;
        cx.notify();
    }

    pub fn set_comment_view(&mut self, view: CommentView, cx: &mut Context<Self>) {
        self.comment_view = view;
        cx.notify();
    }

    pub fn toggle_queue(&mut self, cx: &mut Context<Self>) {
        self.show_queue = !self.show_queue;
        cx.notify();
    }

    /// Esc: close the top-most overlay (queue drawer, then now-playing page).
    pub fn close_overlay(&mut self, cx: &mut Context<Self>) {
        if self.show_queue {
            self.show_queue = false;
        } else if self.show_lyrics {
            self.show_lyrics = false;
        }
        cx.notify();
    }

    fn load_track_social(&mut self, token: u64, track: &Track, cx: &mut Context<Self>) {
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        self.like_count = None;
        let caps = p.capabilities();
        if caps.has(Capability::LikeCount) {
            let id = track.id().to_string();
            let p2 = p.clone();
            self.io(
                cx,
                async move { p2.track_like_count(&id).await },
                move |this, res, _| {
                    if this.play_token == token {
                        this.like_count = res.ok().map(|(_, desc)| desc);
                    }
                },
            );
        }
        if !caps.has(Capability::Comments) {
            self.comments = Load::Idle;
            if self.now_tab == NowTab::Comments {
                self.now_tab = NowTab::Lyrics;
            }
            return;
        }
        self.comments = Load::Loading;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.comments(&id, 0, 30).await },
            move |this, res, _| {
                if this.play_token == token {
                    this.comments = match res {
                        Ok(page) => Load::Ready(page),
                        Err(e) => Load::Failed(e.to_string()),
                    };
                }
            },
        );
    }

    pub fn load_more_comments(&mut self, cx: &mut Context<Self>) {
        let (Some(track), Load::Ready(page)) = (self.current_track().cloned(), &self.comments)
        else {
            return;
        };
        if self.comments_loading_more || !page.has_more {
            return;
        }
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        self.comments_loading_more = true;
        let offset = page.comments.len() as u32;
        let token = self.play_token;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.comments(&id, offset, 30).await },
            move |this, res, cx| {
                this.comments_loading_more = false;
                if this.play_token != token {
                    return;
                }
                match (res, &mut this.comments) {
                    (Ok(more), Load::Ready(page)) => {
                        let mut seen: HashSet<String> =
                            page.comments.iter().map(|c| c.id.clone()).collect();
                        for c in more.comments {
                            if seen.insert(c.id.clone()) {
                                page.comments.push(c);
                            }
                        }
                        page.total = page.total.max(page.comments.len() as u64);
                        page.has_more = more.has_more;
                    }
                    (Err(e), _) => cx.emit(AppEvent::Error(
                        t!("state.comments_load_failed", error = e).into_owned(),
                    )),
                    _ => {}
                }
            },
        );
    }

    pub fn toggle_comment_like(&mut self, comment_id: &str, cx: &mut Context<Self>) {
        let Some(track) = self.current_track().cloned() else {
            return;
        };
        if !self
            .provider_caps(track.key.provider)
            .has(Capability::CommentWrite)
        {
            return;
        }
        if self
            .account(track.key.provider)
            .is_none_or(|a| a.user.is_none())
        {
            cx.emit(AppEvent::Error(t!("state.login_required").into_owned()));
            return;
        }
        let Load::Ready(page) = &mut self.comments else {
            return;
        };
        let mut liked = None;
        for c in page.hot.iter_mut().chain(page.comments.iter_mut()) {
            if c.id == comment_id {
                c.liked = !c.liked;
                c.liked_count = if c.liked {
                    c.liked_count + 1
                } else {
                    c.liked_count.saturating_sub(1)
                };
                liked = Some(c.liked);
            }
        }
        let Some(liked) = liked else { return };
        cx.notify();
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        let (tid, cid) = (track.id().to_string(), comment_id.to_string());
        let rollback = cid.clone();
        self.io(
            cx,
            async move { p.set_comment_liked(&tid, &cid, liked).await },
            move |this, res, cx| {
                if let Err(e) = res {
                    if let Load::Ready(page) = &mut this.comments {
                        for c in page.hot.iter_mut().chain(page.comments.iter_mut()) {
                            if c.id == rollback {
                                c.liked = !liked;
                                c.liked_count = if liked {
                                    c.liked_count.saturating_sub(1)
                                } else {
                                    c.liked_count + 1
                                };
                            }
                        }
                    }
                    cx.emit(AppEvent::Error(
                        t!("state.comment_like_failed", error = e).into_owned(),
                    ));
                }
            },
        );
    }

    /// Returns false when nothing was sent (empty text / signed out).
    pub fn post_comment(&mut self, content: String, cx: &mut Context<Self>) -> bool {
        let content = content.trim().to_string();
        let Some(track) = self.current_track().cloned() else {
            return false;
        };
        if !self
            .provider_caps(track.key.provider)
            .has(Capability::CommentWrite)
        {
            return false;
        }
        if content.is_empty() {
            return false;
        }
        if self
            .account(track.key.provider)
            .is_none_or(|a| a.user.is_none())
        {
            cx.emit(AppEvent::Error(t!("state.login_required").into_owned()));
            return false;
        }
        let Some(p) = self.provider(track.key.provider) else {
            return false;
        };
        let token = self.play_token;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.post_comment(&id, &content).await },
            move |this, res, cx| match res {
                Ok(comment) => {
                    if this.play_token == token
                        && let Load::Ready(page) = &mut this.comments
                    {
                        page.comments.insert(0, comment);
                        page.total += 1;
                    }
                    cx.emit(AppEvent::Notify(t!("state.comment_posted").into_owned()));
                }
                Err(e) => cx.emit(AppEvent::Error(
                    t!("state.comment_post_failed", error = e).into_owned(),
                )),
            },
        );
        true
    }

    fn load_home(&mut self, cx: &mut Context<Self>) {
        let primary = self.primary();
        let Some(p) = self.provider(primary) else {
            return;
        };
        // The home hero shows today's daily picks as a cover deck.
        if self.provider_caps(primary).has(Capability::Daily) {
            self.ensure_loaded(&Route::Daily(primary), false, cx);
        }
        if !matches!(self.home, Load::Ready(_)) {
            if let Some(cached) = self.db.load_collection::<Vec<HomeSection>>(primary, "home") {
                self.home = Load::Ready(cached);
            } else {
                self.home = Load::Loading;
            }
        }
        let had_home = matches!(self.home, Load::Ready(_));
        self.io(cx, async move { p.home().await }, move |this, res, _| {
            if this.primary() != primary {
                return;
            }
            match res {
                Ok(s) => {
                    let _ = this.db.save_collection(primary, "home", &s);
                    this.home = Load::Ready(s);
                }
                Err(_) if had_home && matches!(this.home, Load::Ready(_)) => {}
                Err(e) => {
                    this.home = Load::Failed(e.to_string());
                }
            }
        });
    }

    fn ensure_loaded(&mut self, route: &Route, force: bool, cx: &mut Context<Self>) {
        match route {
            Route::Home => {
                if force || matches!(self.home, Load::Idle | Load::Failed(_)) {
                    self.load_home(cx);
                }
                return;
            }
            Route::Charts => {
                self.load_charts(self.chart_provider, force, cx);
                return;
            }
            Route::Playlists | Route::SavedAlbums | Route::FollowedArtists | Route::Recent => {
                return;
            }
            _ => {}
        }
        if !force && matches!(self.pages.get(route), Some(Load::Ready(_) | Load::Loading)) {
            return;
        }
        // Hydrate from SQLite page cache so navigating to a previously visited
        // playlist/album/artist shows instantly while refreshing in the background.
        if !self.pages.contains_key(route)
            && let Some((_, cache_key)) = route_cache_key(route)
            && let Some((cached, _)) = self.db.load_page::<CachedTrackPage>(&cache_key)
        {
            self.pages.insert(route.clone(), Load::Ready(cached.into()));
        }
        // A forced reload of a shown page keeps the old content on screen
        // (stale-while-revalidate) instead of flashing a spinner.
        let revalidating = matches!(self.pages.get(route), Some(Load::Ready(_)));
        let provider_id = match route {
            Route::Daily(p)
            | Route::Radio(p)
            | Route::Playlist(p, _)
            | Route::Album(p, _)
            | Route::Artist(p, _) => *p,
            _ => self.primary(),
        };
        let Some(p) = self.provider(provider_id) else {
            self.pages.insert(
                route.clone(),
                Load::Failed(
                    t!("state.provider_unsupported", provider = provider_id.name()).into_owned(),
                ),
            );
            return;
        };
        if !revalidating {
            self.pages.insert(route.clone(), Load::Loading);
        }
        let key = route.clone();
        let done = move |this: &mut Self, res: Result<TrackPage>, cx: &mut Context<Self>| {
            let autoplay = res.is_ok() && this.autoplay_route.as_ref() == Some(&key);
            if this.autoplay_route.as_ref() == Some(&key) {
                this.autoplay_route = None;
            }
            match res {
                Ok(page) => {
                    if let Some((pid, cache_key)) = route_cache_key(&key) {
                        let _ = this
                            .db
                            .save_page(&cache_key, pid, &CachedTrackPage::from(&page));
                    }
                    let tracks = page.tracks.clone();
                    this.page_loaded_at.insert(key.clone(), Instant::now());
                    this.pages.insert(key, Load::Ready(page));
                    if autoplay {
                        this.play_list(&tracks, 0, cx);
                    }
                }
                // A failed background refresh keeps what is already shown.
                Err(_) if revalidating && matches!(this.pages.get(&key), Some(Load::Ready(_))) => {}
                Err(e) => {
                    this.pages.insert(key, Load::Failed(e.to_string()));
                }
            }
        };
        match route.clone() {
            Route::Home
            | Route::Charts
            | Route::Playlists
            | Route::SavedAlbums
            | Route::FollowedArtists
            | Route::Recent => {}
            Route::Daily(_) => self.io(
                cx,
                async move {
                    let tracks = p.daily_tracks().await?;
                    Ok(TrackPage {
                        title: PageTitle::Daily,
                        subtitle: PageSubtitle::Daily {
                            count: tracks.len(),
                        },
                        cover_url: tracks.first().and_then(|t| t.album.cover_url.clone()),
                        is_liked_list: false,
                        round_cover: false,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
            Route::Radio(_) => self.io(
                cx,
                async move {
                    // Stations hand out a few tracks per call: fill a screen.
                    let mut tracks: Vec<Track> = Vec::new();
                    for _ in 0..4 {
                        for t in p.radio(None).await? {
                            if !tracks.iter().any(|q| q.key == t.key) {
                                tracks.push(t);
                            }
                        }
                        if tracks.len() >= 9 {
                            break;
                        }
                    }
                    Ok(TrackPage {
                        title: PageTitle::Radio,
                        subtitle: PageSubtitle::Radio {
                            count: tracks.len(),
                        },
                        cover_url: tracks.first().and_then(|t| t.album.cover_url.clone()),
                        is_liked_list: false,
                        round_cover: false,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
            Route::Playlist(pid, id) => self.io(
                cx,
                async move {
                    let pl = p.playlist(&id).await?;
                    let creator = pl.summary.creator.as_ref().map(|c| c.nickname.clone());
                    let title = if pl.summary.is_liked && pid != ProviderId::Local {
                        PageTitle::Liked
                    } else {
                        PageTitle::Text(pl.summary.name)
                    };
                    Ok(TrackPage {
                        title,
                        subtitle: PageSubtitle::Playlist {
                            creator,
                            count: pl.tracks.len(),
                            plays: pl.summary.play_count,
                        },
                        cover_url: pl.summary.cover_url,
                        is_liked_list: pl.summary.is_liked,
                        round_cover: false,
                        tracks: Arc::new(pl.tracks),
                    })
                },
                done,
            ),
            Route::Search(keyword) => {
                // Search results live in `searches`, keyed by tab.
                self.pages.remove(route);
                let kind = self.search_kind;
                self.load_search(keyword, kind, force, cx);
            }
            Route::Album(_, id) => self.io(
                cx,
                async move {
                    let (album, tracks) = p.album(&id).await?;
                    Ok(TrackPage {
                        title: PageTitle::Text(album.name),
                        subtitle: PageSubtitle::Album {
                            artist: album.artist_name,
                            count: tracks.len(),
                        },
                        cover_url: album.cover_url,
                        is_liked_list: false,
                        round_cover: false,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
            Route::Artist(pid, id) => {
                self.artist_loading_more.remove(&(pid, id.clone()));
                self.artist_exhausted.remove(&(pid, id.clone()));
                self.io(
                    cx,
                    async move {
                        let (artist, tracks) = p.artist(&id).await?;
                        Ok(TrackPage {
                            title: PageTitle::Text(artist.name),
                            subtitle: PageSubtitle::Artist {
                                count: tracks.len(),
                                albums: artist.album_count,
                            },
                            cover_url: artist.avatar_url,
                            is_liked_list: false,
                            round_cover: true,
                            tracks: Arc::new(tracks),
                        })
                    },
                    done,
                )
            }
        }
    }

    // ----------------------------------------------------------------- charts

    /// Online platforms that offer song popularity charts, primary first, then
    /// signed-in platforms, then remaining chart-capable platforms.
    pub fn chart_platforms(&self) -> Vec<ProviderId> {
        let primary = self.primary();
        let mut out: Vec<ProviderId> = ProviderId::ALL
            .into_iter()
            .filter(|pid| {
                self.accounts
                    .get(pid)
                    .is_some_and(|a| a.provider.capabilities().has(Capability::Charts))
            })
            .collect();
        out.sort_by_key(|pid| {
            let signed_in = self.accounts.get(pid).is_some_and(|a| a.user.is_some());
            (*pid != primary, !signed_in)
        });
        out
    }

    pub fn chart_list(&self, pid: ProviderId) -> Load<Vec<ChartSummary>> {
        self.chart_lists.get(&pid).cloned().unwrap_or(Load::Idle)
    }

    pub fn selected_chart_id(&self, pid: ProviderId) -> Option<String> {
        if let Some(id) = self.chart_selected.get(&pid) {
            return Some(id.clone());
        }
        if let Some(Load::Ready(list)) = self.chart_lists.get(&pid) {
            return list.first().map(|c| c.id.clone());
        }
        None
    }

    pub fn chart_detail(&self, pid: ProviderId, id: &str) -> Load<Arc<Chart>> {
        self.chart_details
            .get(&(pid, id.to_string()))
            .cloned()
            .unwrap_or(Load::Idle)
    }

    pub fn select_chart_provider(&mut self, pid: ProviderId, cx: &mut Context<Self>) {
        if self.chart_provider != pid {
            self.chart_provider = pid;
            cx.notify();
        }
        self.load_charts(pid, false, cx);
    }

    pub fn select_chart(&mut self, pid: ProviderId, chart_id: String, cx: &mut Context<Self>) {
        self.chart_selected.insert(pid, chart_id.clone());
        self.load_chart_detail(pid, chart_id, false, cx);
        cx.notify();
    }

    pub fn refresh_active_chart(&mut self, cx: &mut Context<Self>) {
        let pid = self.chart_provider;
        self.load_charts(pid, true, cx);
        if let Some(id) = self.selected_chart_id(pid) {
            self.load_chart_detail(pid, id, true, cx);
        }
    }

    pub fn load_charts(&mut self, pid: ProviderId, force: bool, cx: &mut Context<Self>) {
        const CHART_FRESH: Duration = Duration::from_secs(15 * 60);
        let Some(p) = self.provider(pid) else {
            return;
        };
        if !p.capabilities().has(Capability::Charts) {
            return;
        }
        // Hydrate from SQLite so switching platforms shows immediately.
        if !matches!(self.chart_lists.get(&pid), Some(Load::Ready(_)))
            && let Some(cached) = self.db.load_collection::<Vec<ChartSummary>>(pid, "charts")
            && !cached.is_empty()
        {
            let pick = self
                .chart_selected
                .get(&pid)
                .cloned()
                .filter(|id| cached.iter().any(|c| c.id == *id))
                .or_else(|| cached.first().map(|c| c.id.clone()));
            self.chart_lists.insert(pid, Load::Ready(cached));
            if let Some(id) = pick {
                self.chart_selected.insert(pid, id.clone());
                self.load_chart_detail(pid, id, false, cx);
            }
        }
        let is_fresh = self
            .chart_lists_loaded_at
            .get(&pid)
            .is_some_and(|t| t.elapsed() < CHART_FRESH);
        if !force
            && (matches!(self.chart_lists.get(&pid), Some(Load::Loading))
                || (is_fresh && matches!(self.chart_lists.get(&pid), Some(Load::Ready(_)))))
        {
            if let Some(id) = self.selected_chart_id(pid) {
                self.load_chart_detail(pid, id, false, cx);
            }
            return;
        }
        let had = matches!(self.chart_lists.get(&pid), Some(Load::Ready(_)));
        if !had {
            self.chart_lists.insert(pid, Load::Loading);
        }
        self.io(
            cx,
            async move { p.charts().await },
            move |this, res, cx| match res {
                Ok(list) => {
                    let _ = this.db.save_collection(pid, "charts", &list);
                    this.chart_lists_loaded_at.insert(pid, Instant::now());
                    let pick = this
                        .chart_selected
                        .get(&pid)
                        .cloned()
                        .filter(|id| list.iter().any(|c| c.id == *id))
                        .or_else(|| list.first().map(|c| c.id.clone()));
                    this.chart_lists.insert(pid, Load::Ready(list));
                    if let Some(id) = pick {
                        this.chart_selected.insert(pid, id.clone());
                        this.load_chart_detail(pid, id, force, cx);
                    }
                }
                Err(_) if had && matches!(this.chart_lists.get(&pid), Some(Load::Ready(_))) => {}
                Err(e) => {
                    this.chart_lists.insert(pid, Load::Failed(e.to_string()));
                }
            },
        );
    }

    pub fn load_chart_detail(
        &mut self,
        pid: ProviderId,
        id: String,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        const CHART_FRESH: Duration = Duration::from_secs(15 * 60);
        let Some(p) = self.provider(pid) else {
            return;
        };
        let key = (pid, id.clone());
        let cache_key = format!("chart_detail:{}:{}", pid.key(), id);

        if !self.chart_details.contains_key(&key)
            && let Some((cached, _)) = self.db.load_page::<Chart>(&cache_key)
        {
            self.chart_details
                .insert(key.clone(), Load::Ready(Arc::new(cached)));
        }

        let is_fresh = self
            .chart_loaded_at
            .get(&key)
            .is_some_and(|t| t.elapsed() < CHART_FRESH);
        if !force
            && (matches!(self.chart_details.get(&key), Some(Load::Loading))
                || (is_fresh && matches!(self.chart_details.get(&key), Some(Load::Ready(_)))))
        {
            return;
        }
        let had = matches!(self.chart_details.get(&key), Some(Load::Ready(_)));
        if !had {
            self.chart_details.insert(key.clone(), Load::Loading);
        }
        self.io(
            cx,
            async move { p.chart(&id).await },
            move |this, res, _| match res {
                Ok(chart) => {
                    let chart = Arc::new(chart);
                    let _ = this.db.save_page(&cache_key, pid, &*chart);
                    this.chart_loaded_at.insert(key.clone(), Instant::now());
                    this.chart_details.insert(key, Load::Ready(chart));
                }
                Err(_) if had && matches!(this.chart_details.get(&key), Some(Load::Ready(_))) => {}
                Err(e) => {
                    this.chart_details.insert(key, Load::Failed(e.to_string()));
                }
            },
        );
    }

    pub fn play_chart(&mut self, pid: ProviderId, id: &str, index: usize, cx: &mut Context<Self>) {
        if let Some(Load::Ready(chart)) = self.chart_details.get(&(pid, id.to_string())) {
            let tracks: Vec<Track> = chart.entries.iter().map(|e| e.track.clone()).collect();
            if !tracks.is_empty() {
                self.play_list(&tracks, index.min(tracks.len() - 1), cx);
            }
        }
    }

    pub fn shuffle_chart(&mut self, pid: ProviderId, id: &str, cx: &mut Context<Self>) {
        if let Some(Load::Ready(chart)) = self.chart_details.get(&(pid, id.to_string())) {
            let tracks: Vec<Track> = chart.entries.iter().map(|e| e.track.clone()).collect();
            if !tracks.is_empty() {
                self.play_shuffled(&tracks, cx);
            }
        }
    }

    // ----------------------------------------------------------------- search

    pub fn search_result(&self, keyword: &str, kind: SearchKind) -> Load<SearchPage> {
        self.search_result_for(self.search_provider, keyword, kind)
    }

    pub fn search_result_for(
        &self,
        pid: ProviderId,
        keyword: &str,
        kind: SearchKind,
    ) -> Load<SearchPage> {
        self.searches
            .get(&(pid, keyword.to_string(), kind))
            .cloned()
            .unwrap_or(Load::Idle)
    }

    /// Platforms searched by the all-platforms view, one section each: the
    /// primary platform, then signed-in platforms, then the local library.
    /// Platforms the user hasn't signed in to are never queried there.
    pub fn search_platforms(&self) -> Vec<ProviderId> {
        let primary = self.primary();
        let mut list = Vec::new();
        if self.accounts.contains_key(&primary) {
            list.push(primary);
        }
        for (pid, _) in self.signed_in() {
            if pid != primary {
                list.push(pid);
            }
        }
        if primary != ProviderId::Local && self.accounts.contains_key(&ProviderId::Local) {
            list.push(ProviderId::Local);
        }
        list
    }

    /// Whether the search page currently shows the all-platforms view.
    pub fn searching_all(&self) -> bool {
        self.search_all && self.search_platforms().len() > 1
    }

    /// Search-box dropdown entries for `keyword` (hot searches when empty),
    /// always from the primary platform.
    pub fn suggestions(&self, keyword: &str) -> Load<Vec<String>> {
        self.suggestions
            .get(keyword.trim())
            .cloned()
            .unwrap_or(Load::Idle)
    }

    pub fn request_suggestions(&mut self, keyword: &str, cx: &mut Context<Self>) {
        let keyword = keyword.trim().to_string();
        if let Some(Load::Ready(_) | Load::Loading) = self.suggestions.get(&keyword) {
            return;
        }
        let Some(p) = self.provider(self.primary()) else {
            return;
        };
        // Typed keywords are many and short-lived; hot searches are kept.
        if self.suggestions.len() > 200 {
            self.suggestions.retain(|k, _| k.is_empty());
        }
        self.suggestions.insert(keyword.clone(), Load::Loading);
        let kw = keyword.clone();
        self.io(
            cx,
            async move {
                if kw.is_empty() {
                    p.hot_searches().await
                } else {
                    p.search_suggestions(&kw).await
                }
            },
            move |this, res, _| {
                let value = match res {
                    Ok(list) => Load::Ready(list),
                    // A platform without the endpoint just shows nothing.
                    Err(e) if is_unsupported(&e) => Load::Ready(Vec::new()),
                    Err(e) => {
                        log::debug!("search suggestions for {keyword:?} failed: {e}");
                        Load::Failed(e.to_string())
                    }
                };
                this.suggestions.insert(keyword, value);
            },
        );
    }

    pub fn set_search_kind(&mut self, kind: SearchKind, cx: &mut Context<Self>) {
        self.search_kind = kind;
        if let Route::Search(keyword) = self.route.clone() {
            self.load_search(keyword, kind, false, cx);
        }
        cx.notify();
    }

    pub fn set_search_provider(&mut self, pid: ProviderId, cx: &mut Context<Self>) {
        if !self.accounts.contains_key(&pid) || (!self.search_all && self.search_provider == pid) {
            return;
        }
        self.search_all = false;
        self.search_provider = pid;
        let kind = self.search_kind;
        if let Route::Search(keyword) = self.route.clone() {
            self.load_search(keyword, kind, false, cx);
        }
        cx.notify();
    }

    /// Switch the search page to one section per platform. Only the first
    /// (primary) platform is queried right away; the other sections load as
    /// they scroll into view (`load_search_from` from the page).
    pub fn set_search_all(&mut self, cx: &mut Context<Self>) {
        if self.search_all {
            return;
        }
        self.search_all = true;
        if let Some(&first) = self.search_platforms().first() {
            self.search_provider = first;
        }
        let kind = self.search_kind;
        if let Route::Search(keyword) = self.route.clone() {
            self.load_search(keyword, kind, false, cx);
        }
        cx.notify();
    }

    fn load_search(
        &mut self,
        keyword: String,
        kind: SearchKind,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if self.searching_all() {
            let platforms = self.search_platforms();
            if let Some(&first) = platforms.first() {
                self.search_provider = first;
            }
            // A refresh re-runs the sections that already ran; the rest
            // still wait until they are shown.
            for (i, pid) in platforms.into_iter().enumerate() {
                let started = self.searches.contains_key(&(pid, keyword.clone(), kind));
                if i == 0 || (force && started) {
                    self.load_search_from(pid, keyword.clone(), kind, force, cx);
                }
            }
            return;
        }
        let pid = self.search_provider;
        self.load_search_from(pid, keyword, kind, force, cx);
    }

    /// Run one platform's search unless it already ran (or `force`).
    pub fn load_search_from(
        &mut self,
        pid: ProviderId,
        keyword: String,
        kind: SearchKind,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let key = (pid, keyword.clone(), kind);
        if !force
            && matches!(
                self.searches.get(&key),
                Some(Load::Ready(_) | Load::Loading)
            )
        {
            return;
        }
        let Some(p) = self.provider(pid) else {
            return;
        };
        self.searches.insert(key.clone(), Load::Loading);
        self.search_loading_more.remove(&key);
        self.search_exhausted.remove(&key);
        let limit = if pid == ProviderId::Bilibili {
            50
        } else if kind == SearchKind::Tracks {
            100
        } else {
            60
        };
        self.io(
            cx,
            async move { p.search(&keyword, kind, 0, limit).await },
            move |this, res, cx| {
                let autoplay = kind == SearchKind::Tracks
                    && pid == this.search_provider
                    && this.autoplay_route == Some(Route::Search(key.1.clone()));
                if let (
                    true,
                    Ok(SearchPage {
                        results: SearchResults::Tracks(tracks),
                        ..
                    }),
                ) = (autoplay, &res)
                {
                    this.autoplay_route = None;
                    let tracks = tracks.clone();
                    this.play_list(&tracks, 0, cx);
                }
                this.searches.insert(
                    key,
                    match res {
                        Ok(page) => Load::Ready(page),
                        // A platform without this kind of search has no results.
                        Err(e) if is_unsupported(&e) => Load::Ready(SearchPage {
                            total: 0,
                            results: SearchResults::empty(kind),
                        }),
                        Err(e) => Load::Failed(e.to_string()),
                    },
                );
            },
        );
    }

    pub fn can_load_more_search(&self, pid: ProviderId, keyword: &str, kind: SearchKind) -> bool {
        let key = (pid, keyword.to_string(), kind);
        if self.search_exhausted.contains(&key) {
            return false;
        }
        matches!(
            self.searches.get(&key),
            Some(Load::Ready(page)) if !page.is_empty() && (page.len() as u64) < page.total
        )
    }

    pub fn is_loading_more_search(
        &self,
        pid: ProviderId,
        keyword: &str,
        kind: SearchKind,
    ) -> bool {
        self.search_loading_more
            .contains(&(pid, keyword.to_string(), kind))
    }

    pub fn load_more_search(
        &mut self,
        pid: ProviderId,
        keyword: String,
        kind: SearchKind,
        cx: &mut Context<Self>,
    ) {
        if !self.can_load_more_search(pid, &keyword, kind) {
            return;
        }
        let key = (pid, keyword.clone(), kind);
        if !self.search_loading_more.insert(key.clone()) {
            return;
        }
        let offset = match self.searches.get(&key) {
            Some(Load::Ready(page)) => page.len() as u32,
            _ => {
                self.search_loading_more.remove(&key);
                return;
            }
        };
        let Some(p) = self.provider(pid) else {
            self.search_loading_more.remove(&key);
            return;
        };
        let limit = if pid == ProviderId::Bilibili {
            50
        } else if kind == SearchKind::Tracks {
            100
        } else {
            60
        };
        cx.notify();
        self.io(
            cx,
            async move { p.search(&keyword, kind, offset, limit).await },
            move |this, res, cx| {
                this.search_loading_more.remove(&key);
                match res {
                    Ok(next) => {
                        let mut added = 0usize;
                        if let Some(Load::Ready(page)) = this.searches.get_mut(&key) {
                            page.total = page.total.max(next.total);
                            match (&mut page.results, next.results) {
                                (SearchResults::Tracks(dst), SearchResults::Tracks(src)) => {
                                    for item in src {
                                        if !dst.iter().any(|old| old.key == item.key) {
                                            dst.push(item);
                                            added += 1;
                                        }
                                    }
                                }
                                (
                                    SearchResults::Playlists(dst),
                                    SearchResults::Playlists(src),
                                ) => {
                                    for item in src {
                                        if !dst.iter().any(|old| old.id == item.id) {
                                            dst.push(item);
                                            added += 1;
                                        }
                                    }
                                }
                                (SearchResults::Albums(dst), SearchResults::Albums(src)) => {
                                    for item in src {
                                        if !dst.iter().any(|old| old.id == item.id) {
                                            dst.push(item);
                                            added += 1;
                                        }
                                    }
                                }
                                (SearchResults::Artists(dst), SearchResults::Artists(src)) => {
                                    for item in src {
                                        if !dst.iter().any(|old| old.id == item.id) {
                                            dst.push(item);
                                            added += 1;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        if added == 0 {
                            this.search_exhausted.insert(key);
                        }
                    }
                    Err(e) => {
                        cx.emit(AppEvent::Error(e.to_string()));
                    }
                }
            },
        );
    }

    // --------------------------------------------------------------- settings

    /// Choose which platform drives the home page (and default search).
    pub fn set_primary(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        if !self.accounts.contains_key(&id)
            || !self.provider_caps(id).has(Capability::Home)
            || self.settings.primary == id
        {
            return;
        }
        self.settings.primary = id;
        self.search_provider = id;
        self.suggestions.clear();
        self.save_settings();
        self.home = Load::Idle;
        self.load_home(cx);
        cx.emit(AppEvent::Notify(
            t!("state.home_source_changed", provider = id.name()).into_owned(),
        ));
        cx.notify();
    }

    pub fn set_ui_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        self.settings.ui_scale = scale.clamp(0.8, 1.6);
        crate::ui::widgets::set_scale(self.settings.ui_scale * UI_BASE);
        crate::theme::reapply(cx);
        self.save_settings();
        cx.notify();
    }

    pub fn set_language(&mut self, language: crate::i18n::Language, cx: &mut Context<Self>) {
        if self.settings.language == language {
            return;
        }
        self.settings.language = language;
        language.apply();
        // Home sections are generated by providers and carry their own text.
        self.home = Load::Idle;
        if self.route == Route::Home {
            self.load_home(cx);
        }
        self.save_settings();
        cx.emit(AppEvent::LanguageChanged);
        cx.notify();
    }

    /// Change quality and re-load the current song at the same position.
    pub fn set_quality(&mut self, q: Quality, cx: &mut Context<Self>) {
        if self.settings.quality == q {
            return;
        }
        self.settings.quality = q;
        self.save_settings();
        self.clear_prefetch();
        let resume = self.loaded_generation.is_some()
            && !matches!(
                self.status.state,
                PlaybackState::Idle | PlaybackState::Error(_)
            );
        if resume && self.queue.current().is_some() {
            let at = self.status.position;
            let autoplay = self.is_playing();
            self.load_current(at, autoplay, LoadKind::QualitySwitch, cx);
        } else {
            cx.emit(AppEvent::Notify(
                t!("state.quality_changed", quality = q.label()).into_owned(),
            ));
        }
        cx.notify();
    }

    // --------------------------------------------------------------- playback

    pub fn current_track(&self) -> Option<&Track> {
        self.queue.current()
    }

    pub fn is_playing(&self) -> bool {
        matches!(
            self.status.state,
            PlaybackState::Playing | PlaybackState::Loading
        )
    }

    /// Play a route's tracks now, or as soon as they finish loading.
    pub fn play_route_when_ready(&mut self, route: Route, cx: &mut Context<Self>) {
        if let Route::Search(keyword) = &route {
            if let Load::Ready(SearchPage {
                results: SearchResults::Tracks(tracks),
                ..
            }) = self.search_result(keyword, SearchKind::Tracks)
            {
                self.play_list(&tracks, 0, cx);
            } else {
                self.autoplay_route = Some(route.clone());
            }
            return;
        }
        if let Some(Load::Ready(page)) = self.pages.get(&route).cloned() {
            self.play_list(&page.tracks, 0, cx);
        } else {
            self.autoplay_route = Some(route.clone());
            self.ensure_loaded(&route, false, cx);
        }
    }

    pub fn play_list(&mut self, tracks: &[Track], start: usize, cx: &mut Context<Self>) {
        if tracks.is_empty() {
            return;
        }
        // Clicking the track that is already playing just resumes it.
        if let Some(cur) = self.current_track()
            && tracks.get(start).is_some_and(|t| t.key == cur.key)
            && self.queue.len() == tracks.len()
        {
            if !self.is_playing() {
                self.toggle_play(cx);
            }
            return;
        }
        self.record_current_position();
        self.queue
            .replace(tracks.to_vec(), start.min(tracks.len() - 1));
        self.radio = self.radio_for_list(tracks);
        self.failures = 0;
        self.start_current(cx);
    }

    /// Playing a radio page's tracks keeps the station going.
    fn radio_for_list(&self, tracks: &[Track]) -> Option<RadioSession> {
        let Route::Radio(pid) = self.route else {
            return None;
        };
        let page = self.pages.get(&self.route)?.ready()?;
        (page.tracks.first().map(|t| &t.key) == tracks.first().map(|t| &t.key)).then_some(
            RadioSession {
                provider: pid,
                seed: None,
            },
        )
    }

    /// Start a station of songs similar to `track` (its own platform).
    pub fn start_similar_radio(&mut self, track: Track, cx: &mut Context<Self>) {
        let pid = track.key.provider;
        let Some(p) = self.provider(pid) else {
            return;
        };
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.radio(Some(&id)).await },
            move |this, res, cx| match res {
                Ok(similar) if !similar.is_empty() => {
                    let mut list = vec![track.clone()];
                    list.extend(similar.into_iter().filter(|t| t.key != track.key));
                    this.play_list(&list, 0, cx);
                    this.radio = Some(RadioSession {
                        provider: pid,
                        seed: Some(track.id().to_string()),
                    });
                    cx.emit(AppEvent::Notify(
                        t!("state.radio_started", name = track.name).into_owned(),
                    ));
                }
                Ok(_) => cx.emit(AppEvent::Notify(t!("state.radio_empty").into_owned())),
                Err(e) => cx.emit(AppEvent::Error(e.to_string())),
            },
        );
    }

    pub fn set_autoplay(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.autoplay = on;
        self.save_settings();
        cx.notify();
    }

    /// Keep a station going, or continue a finished queue with similar songs
    /// (when autoplay is on): fetch the next batch shortly before the end.
    fn maybe_extend_queue(&mut self, cx: &mut Context<Self>) {
        if self.radio_fetching
            || self.radio_retry_at.is_some_and(|t| t > Instant::now())
            || self.queue.mode() == PlayMode::RepeatOne
        {
            return;
        }
        let (Some(pos), Some(current)) = (self.queue.cursor(), self.queue.current().cloned())
        else {
            return;
        };
        let remaining = self.queue.order().len().saturating_sub(pos + 1);
        let (pid, seed) = match &self.radio {
            Some(r) if remaining <= 1 => {
                // Similar-song stations re-seed from the newest track of
                // their platform so they drift instead of repeating.
                let seed = r.seed.as_ref().map(|s| {
                    self.queue
                        .tracks()
                        .iter()
                        .rev()
                        .find(|t| t.key.provider == r.provider)
                        .map(|t| t.id().to_string())
                        .unwrap_or_else(|| s.clone())
                });
                (r.provider, seed)
            }
            None if self.settings.autoplay
                && remaining == 0
                && self
                    .provider_caps(current.key.provider)
                    .has(Capability::Radio) =>
            {
                (current.key.provider, Some(current.id().to_string()))
            }
            _ => return,
        };
        let Some(p) = self.provider(pid) else {
            return;
        };
        self.radio_fetching = true;
        let continuing = self.radio.is_none();
        self.io(
            cx,
            async move { p.radio(seed.as_deref()).await.map(|t| (t, seed)) },
            move |this, res, cx| {
                this.radio_fetching = false;
                let added = match res {
                    Ok((tracks, seed)) => {
                        let added = this.queue.append(tracks);
                        if added > 0 && continuing {
                            this.radio = Some(RadioSession {
                                provider: pid,
                                seed,
                            });
                        }
                        added
                    }
                    Err(e) => {
                        log::warn!("radio batch from {} failed: {e}", pid.name());
                        0
                    }
                };
                if added == 0 {
                    this.radio_retry_at = Some(Instant::now() + RADIO_RETRY);
                } else {
                    this.radio_retry_at = None;
                    this.clear_prefetch();
                    this.save_playback_queue();
                    cx.notify();
                }
            },
        );
    }

    pub fn play_shuffled(&mut self, tracks: &[Track], cx: &mut Context<Self>) {
        if tracks.is_empty() {
            return;
        }
        self.set_mode(PlayMode::Shuffle, cx);
        let start = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0))
            % tracks.len();
        self.record_current_position();
        self.queue.replace(tracks.to_vec(), start);
        self.radio = self.radio_for_list(tracks);
        self.failures = 0;
        self.start_current(cx);
    }

    pub fn play_queue_index(&mut self, index: usize, cx: &mut Context<Self>) {
        self.record_current_position();
        if self.queue.jump_to(index).is_some() {
            self.failures = 0;
            self.start_current(cx);
        }
    }

    /// Insert `track` right after the current song (or start playing it if the
    /// queue is empty).
    pub fn play_next(&mut self, track: Track, cx: &mut Context<Self>) {
        if self.queue.is_empty() {
            self.play_list(&[track], 0, cx);
            return;
        }
        self.queue.enqueue_next(track);
        self.clear_prefetch();
        self.save_playback_queue();
        cx.emit(AppEvent::Notify(t!("state.play_next_added").into_owned()));
        cx.notify();
    }

    pub fn remove_from_queue(&mut self, index: usize, cx: &mut Context<Self>) {
        let was_current = self.queue.current_index() == Some(index);
        self.queue.remove(index);
        self.clear_prefetch();
        if was_current {
            if self.queue.current().is_some() {
                self.start_current(cx);
            } else {
                self.stop_playback();
                self.save_playback_queue();
            }
        } else {
            self.save_playback_queue();
        }
        cx.notify();
    }

    /// Drag-and-drop reordering in the queue card.
    pub fn move_in_queue(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to {
            return;
        }
        self.queue.move_track(from, to);
        self.clear_prefetch();
        self.save_playback_queue();
        cx.notify();
    }

    pub fn clear_queue(&mut self, cx: &mut Context<Self>) {
        self.queue.clear();
        self.radio = None;
        self.clear_prefetch();
        self.stop_playback();
        self.save_playback_queue();
        cx.notify();
    }

    /// The engine playing the current track.
    fn backend(&self) -> &dyn PlaybackBackend {
        self.backends
            .iter()
            .find(|b| b.kind() == self.active_backend)
            .unwrap_or(&self.backends[0])
            .as_ref()
    }

    /// The current track plays in an official player (Spotify), not Mono's engine.
    pub fn on_official_player(&self) -> bool {
        self.current_track()
            .is_some_and(|t| t.key.provider.official_player())
    }

    fn backend_for(&self, kind: BackendKind) -> Option<Arc<dyn PlaybackBackend>> {
        self.backends.iter().find(|b| b.kind() == kind).cloned()
    }

    fn stop_playback(&mut self) {
        self.record_current_position();
        self.backend().stop();
        self.current_stream = None;
        self.play_token += 1;
        self.loaded_generation = None;
        self.status = Status::default();
        self.lyrics = Load::Idle;
        self.chapters.clear();
    }

    pub fn next(&mut self, cx: &mut Context<Self>) {
        self.record_current_position();
        if self.queue.advance(false).is_some() {
            self.start_current(cx);
        }
    }

    pub fn previous(&mut self, cx: &mut Context<Self>) {
        // Like most players: restart the song if we are a few seconds in.
        if self.status.position > Duration::from_secs(5) {
            self.seek(Duration::ZERO, cx);
            return;
        }
        self.record_current_position();
        if self.queue.back().is_some() {
            self.start_current(cx);
        }
    }

    pub fn play(&mut self, cx: &mut Context<Self>) {
        if !self.is_playing() {
            self.toggle_play(cx);
        }
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if self.is_playing() {
            self.toggle_play(cx);
        }
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        match self.status.state {
            PlaybackState::Playing | PlaybackState::Loading => {
                self.backend().pause();
                self.status.state = PlaybackState::Paused;
                self.save_playback();
            }
            PlaybackState::Paused => {
                // Restored session (not yet loaded into the audio engine): load at saved position.
                if self.loaded_generation.is_none() && self.queue.current().is_some() {
                    let at = self.status.position;
                    self.load_current(at, true, LoadKind::Resume, cx);
                } else if self.status.buffered < 0.999
                    && self
                        .current_stream
                        .as_ref()
                        .is_some_and(|st| st.expires_within(60_000))
                {
                    // After a long pause the signed URL may be dead before the
                    // download finished: fetch a fresh one and resume in place.
                    let at = self.status.position;
                    self.load_current(at, true, LoadKind::Refresh, cx);
                } else {
                    self.backend().play();
                    self.status.state = PlaybackState::Playing;
                }
            }
            PlaybackState::Idle | PlaybackState::Ended | PlaybackState::Error(_) => {
                if self.queue.current().is_some() {
                    self.start_current(cx);
                } else if let Some(Load::Ready(page)) = self.pages.get(&self.route).cloned() {
                    self.play_list(&page.tracks, 0, cx);
                }
            }
        }
        cx.notify();
    }

    pub fn seek(&mut self, to: Duration, cx: &mut Context<Self>) {
        if self.loaded_generation.is_some() {
            self.backend().seek(to);
        }
        self.status.position = to;
        self.save_playback();
        cx.notify();
    }

    pub fn skip_by(&mut self, delta_secs: i64, cx: &mut Context<Self>) {
        if self.queue.current().is_none() {
            return;
        }
        let cur = self.status.position.as_millis() as i64;
        let max = self.status.duration.as_millis() as i64;
        let next = (cur + delta_secs * 1000).max(0);
        let clamped = if max > 0 { next.min(max) } else { next };
        self.seek(Duration::from_millis(clamped as u64), cx);
    }

    pub fn set_speed(&mut self, speed: f32, cx: &mut Context<Self>) {
        let clamped = speed.clamp(mono_audio::MIN_SPEED, mono_audio::MAX_SPEED);
        if (clamped - self.settings.speed).abs() < 0.005 {
            return;
        }
        self.settings.speed = clamped;
        for b in &self.backends {
            b.set_speed(clamped);
        }
        self.save_settings();
        cx.notify();
    }

    pub fn set_output_device(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let normalized = name.filter(|s| !s.is_empty());
        if self.settings.output_device == normalized {
            return;
        }
        self.settings.output_device = normalized.clone();
        for b in &self.backends {
            b.set_output_device(normalized.clone());
        }
        self.save_settings();
        cx.notify();
    }

    pub fn active_output_device(&self) -> Option<String> {
        self.status
            .output_device
            .clone()
            .or_else(|| self.backend().status().output_device)
    }

    pub fn set_transcript_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.settings.transcript_mode == on {
            return;
        }
        self.settings.transcript_mode = on;
        self.save_settings();
        cx.notify();
    }

    /// Amplitude factor for a stream's loudness gain (1.0 when off).
    fn track_gain(&self, gain_mb: Option<i32>) -> f32 {
        if self.settings.normalize {
            mono_core::gain_factor(gain_mb)
        } else {
            1.0
        }
    }

    pub fn set_normalize(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.normalize = on;
        self.save_settings();
        // Apply to the playing track right away.
        let gain = self.track_gain(self.current_stream.as_ref().and_then(|s| s.gain_mb));
        self.backend().set_gain(gain);
        cx.notify();
    }

    pub fn toggle_desktop_lyrics_translation(&mut self, cx: &mut Context<Self>) {
        self.settings.desktop_lyrics_translation = !self.settings.desktop_lyrics_translation;
        self.save_settings();
        cx.notify();
    }

    pub fn adjust_desktop_lyrics_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        let next = (self.settings.desktop_lyrics_font_size + delta).clamp(16.0, 36.0);
        if (next - self.settings.desktop_lyrics_font_size).abs() > 0.01 {
            self.settings.desktop_lyrics_font_size = next;
            self.save_settings();
            cx.notify();
        }
    }

    /// Stop playback after `minutes`, or at the end of the current track
    /// (`None` minutes with `after_track`), or cancel (`SleepTimer::Off`).
    pub fn set_sleep_timer(&mut self, timer: SleepTimer, cx: &mut Context<Self>) {
        self.restore_sleep_fade();
        self.sleep = timer;
        let msg = match timer {
            SleepTimer::Off => t!("sleep.cancelled"),
            SleepTimer::At(at) => {
                let mins = at
                    .saturating_duration_since(Instant::now())
                    .as_secs()
                    .div_ceil(60);
                t!("sleep.set_minutes", minutes = mins)
            }
            SleepTimer::AfterTrack => t!("sleep.set_after_track"),
        };
        cx.emit(AppEvent::Notify(msg.into_owned()));
        cx.notify();
    }

    /// Time left on a timed sleep timer.
    pub fn sleep_remaining(&self) -> Option<Duration> {
        match self.sleep {
            SleepTimer::At(at) => Some(at.saturating_duration_since(Instant::now())),
            _ => None,
        }
    }

    /// Fade out over the last seconds of a sleep timer, then pause.
    fn check_sleep_timer(&mut self, cx: &mut Context<Self>) {
        let SleepTimer::At(at) = self.sleep else {
            return;
        };
        let left = at.saturating_duration_since(Instant::now());
        if left.is_zero() {
            self.sleep = SleepTimer::Off;
            self.pause(cx);
            self.restore_sleep_fade();
            cx.emit(AppEvent::Notify(t!("sleep.done").into_owned()));
            cx.notify();
        } else {
            if left < SLEEP_FADE && self.is_playing() {
                let f = left.as_secs_f32() / SLEEP_FADE.as_secs_f32();
                self.backend().set_volume(self.settings.volume * f);
                self.sleep_fading = true;
            }
            let sec = left.as_secs();
            if sec != self.sleep_shown_sec {
                self.sleep_shown_sec = sec;
                cx.notify();
            }
        }
    }

    fn restore_sleep_fade(&mut self) {
        if self.sleep_fading {
            self.sleep_fading = false;
            for b in &self.backends {
                b.set_volume(self.settings.volume);
            }
        }
    }

    pub fn set_volume(&mut self, v: f32, cx: &mut Context<Self>) {
        self.settings.volume = v.clamp(0.0, 1.0);
        for b in &self.backends {
            b.set_volume(self.settings.volume);
        }
        self.save_settings();
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: PlayMode, cx: &mut Context<Self>) {
        self.settings.mode = mode;
        self.queue.set_mode(mode);
        self.clear_prefetch();
        self.save_settings();
        self.save_playback_queue();
        cx.notify();
    }

    pub fn cycle_mode(&mut self, cx: &mut Context<Self>) {
        let next = self.settings.mode.next();
        self.set_mode(next, cx);
        cx.emit(AppEvent::Notify(next.label().into()));
    }

    fn clear_prefetch(&mut self) {
        self.prefetched = None;
        self.prefetching = None;
        for b in &self.backends {
            b.cancel_prefetch();
        }
    }

    /// Fetch lyrics, qualities and comments for a restored track without
    /// starting audio playback.
    fn restore_track_metadata(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        let token = self.play_token;
        self.lyrics = Load::Loading;
        self.load_track_social(token, &track, cx);
        self.load_track_aux(token, &track, cx);
    }

    fn load_track_aux(&mut self, token: u64, track: &Track, cx: &mut Context<Self>) {
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        let caps = p.capabilities();
        if caps.has(Capability::Qualities) {
            let id = track.id().to_string();
            let p_q = p.clone();
            self.io(
                cx,
                async move { p_q.track_qualities(&id).await },
                move |this, res, _| {
                    if this.play_token == token {
                        this.track_qualities = res.ok();
                    }
                },
            );
        }
        {
            let id = track.id().to_string();
            let p_ch = p.clone();
            self.io(
                cx,
                async move { p_ch.chapters(&id).await },
                move |this, res, cx| {
                    if this.play_token == token {
                        this.chapters = res.unwrap_or_default();
                        cx.notify();
                    }
                },
            );
        }
        if track.key.provider != ProviderId::Local
            && let Some(cached) = self.db.load_lyrics(track.key.provider, track.id())
            && !cached.lyrics.is_empty()
        {
            self.lyrics = Load::Ready(cached.lyrics.clone());
            let fresh = now_ms().saturating_sub(cached.updated_at_ms) < LYRICS_CACHE_TTL_MS;
            if cached.has_word_timing || fresh {
                return;
            }
        }
        if !caps.has(Capability::Lyrics) {
            self.load_fallback_lyrics(token, track.clone(), cx);
            return;
        }
        let id = track.id().to_string();
        let track_for_upgrade = track.clone();
        self.io(
            cx,
            async move { p.lyrics(&id).await },
            move |this, res, cx| {
                if this.play_token != token {
                    return;
                }
                match res {
                    Ok(l) => {
                        if l.is_empty() && track_for_upgrade.key.provider == ProviderId::Bilibili {
                            this.load_fallback_lyrics(token, track_for_upgrade, cx);
                            return;
                        }
                        if !l.is_empty() && track_for_upgrade.key.provider != ProviderId::Local {
                            let _ = this.db.save_lyrics(
                                track_for_upgrade.key.provider,
                                track_for_upgrade.id(),
                                &l,
                            );
                        }
                        let should_upgrade = !l.has_word_timing()
                            && l.lines.len() >= 3
                            && track_for_upgrade.key.provider != ProviderId::Bilibili;
                        this.lyrics = Load::Ready(l.clone());
                        if should_upgrade {
                            this.maybe_upgrade_word_lyrics(token, track_for_upgrade, l, cx);
                        }
                    }
                    Err(e) if is_unsupported(&e) => {
                        this.lyrics = Load::Ready(Lyrics::default());
                    }
                    Err(e) => {
                        if !matches!(this.lyrics, Load::Ready(_)) {
                            this.lyrics = Load::Failed(e.to_string());
                        }
                    }
                }
            },
        );
    }

    /// For platforms without lyrics (Spotify), look the song up on a platform
    /// that has them and only accept a confident match (same title, and the
    /// same artist or a duration within two seconds).
    fn load_fallback_lyrics(&mut self, token: u64, track: Track, cx: &mut Context<Self>) {
        let candidates: Vec<Arc<dyn MusicProvider>> = [ProviderId::QqMusic, ProviderId::NetEase]
            .into_iter()
            .filter(|pid| *pid != track.key.provider)
            .filter_map(|pid| self.provider(pid))
            .filter(|p| p.capabilities().has(Capability::Lyrics))
            .collect();
        if candidates.is_empty() {
            self.lyrics = Load::Ready(Lyrics::default());
            return;
        }
        let query = match track.artists.first() {
            Some(a) => format!("{} {}", track.name, a.name),
            None => track.name.clone(),
        };
        let track_provider = track.key.provider;
        let track_id = track.key.id.clone();
        self.io(
            cx,
            async move {
                for provider in candidates {
                    let Ok(page) = provider.search(&query, SearchKind::Tracks, 0, 8).await else {
                        continue;
                    };
                    let SearchResults::Tracks(found) = page.results else {
                        continue;
                    };
                    let Some(best) = pick_lyric_fallback(&track, &found) else {
                        continue;
                    };
                    if let Ok(l) = provider.lyrics(best.id()).await
                        && !l.lines.is_empty()
                    {
                        return Ok(l);
                    }
                }
                Ok(Lyrics::default())
            },
            move |this, res, cx| {
                if this.play_token != token {
                    return;
                }
                let lyrics = res.unwrap_or_default();
                if !lyrics.is_empty() && track_provider != ProviderId::Local {
                    let _ = this.db.save_lyrics(track_provider, &track_id, &lyrics);
                }
                this.lyrics = Load::Ready(lyrics);
                cx.notify();
            },
        );
    }

    /// When the track's own provider only returned line-level LRC, silently look
    /// up word-by-word lyrics (QRC / YRC) on another available provider so songs
    /// still get smooth Apple Music-style syllable sweeps.
    fn maybe_upgrade_word_lyrics(
        &mut self,
        token: u64,
        track: Track,
        original: Lyrics,
        cx: &mut Context<Self>,
    ) {
        let mut candidates: Vec<Arc<dyn MusicProvider>> = Vec::new();
        for pid in [ProviderId::QqMusic, ProviderId::NetEase] {
            if pid == track.key.provider {
                continue;
            }
            if let Some(p) = self.provider(pid)
                && p.capabilities().has(Capability::Lyrics)
            {
                candidates.push(p);
            }
        }
        if candidates.is_empty() {
            return;
        }
        let artist = track.artist_names();
        let query = if artist.is_empty() || artist == "未知歌手" || artist == "未知创作者" {
            track.name.clone()
        } else {
            format!("{} {}", track.name, artist)
        };
        let track_provider = track.key.provider;
        let track_id = track.key.id.clone();
        let fallback_lyrics = original;
        self.io(
            cx,
            async move {
                for provider in candidates {
                    let Ok(page) = provider.search(&query, SearchKind::Tracks, 0, 6).await else {
                        continue;
                    };
                    let SearchResults::Tracks(found) = page.results else {
                        continue;
                    };
                    let Some(best) = pick_strict_lyric_match(&track, &found) else {
                        continue;
                    };
                    let Ok(mut upgraded) = provider.lyrics(best.id()).await else {
                        continue;
                    };
                    if !upgraded.has_word_timing() {
                        continue;
                    }
                    // Sanity check: line count should be in the same ballpark as the original.
                    if upgraded.lines.len() * 3 < fallback_lyrics.lines.len() {
                        continue;
                    }
                    upgraded.fill_missing_translations(&fallback_lyrics);
                    return Ok(Some(upgraded));
                }
                Ok(None)
            },
            move |this, res, cx| {
                if this.play_token != token {
                    return;
                }
                if let Ok(Some(upgraded)) = res {
                    log::debug!(
                        "upgraded lyrics to word-by-word ({} lines)",
                        upgraded.lines.len()
                    );
                    if track_provider != ProviderId::Local {
                        let _ = this.db.save_lyrics(track_provider, &track_id, &upgraded);
                    }
                    this.lyrics = Load::Ready(upgraded);
                    cx.notify();
                }
            },
        );
    }

    fn start_current(&mut self, cx: &mut Context<Self>) {
        let resume = self
            .queue
            .current()
            .map(|t| self.saved_resume_position(t))
            .unwrap_or(Duration::ZERO);
        self.load_current(resume, true, LoadKind::Fresh, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn load_into_engine(
        &mut self,
        track: &Track,
        info: StreamSource,
        start_at: Duration,
        autoplay: bool,
        kind: LoadKind,
        cache_key: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if info.trial && !matches!(kind, LoadKind::Refresh | LoadKind::Resume) {
            cx.emit(AppEvent::Notify(t!("state.trial_only").into_owned()));
        }
        let wanted = self.settings.quality;
        self.stream_quality = info.quality;
        if kind == LoadKind::QualitySwitch {
            match info.quality {
                Some(got) if got != wanted => cx.emit(AppEvent::Notify(
                    t!(
                        "state.quality_unavailable",
                        quality = wanted.label(),
                        used = got.label()
                    )
                    .into_owned(),
                )),
                _ => cx.emit(AppEvent::Notify(
                    t!("state.quality_switched", quality = wanted.label()).into_owned(),
                )),
            }
        }
        let Some(backend) = self.backend_for(BackendKind::Engine) else {
            return;
        };
        if self.active_backend != BackendKind::Engine {
            self.backend().stop();
            self.active_backend = BackendKind::Engine;
        }
        let dur_ms = if track.duration_ms > 0 {
            track.duration_ms
        } else {
            info.duration_ms.unwrap_or(0)
        };
        let duration = Duration::from_millis(dur_ms);
        if self.status.duration.is_zero() && !duration.is_zero() {
            self.status.duration = duration;
        }
        let cache_meta = cache_key.as_ref().map(|_| CachedAudioMeta {
            format: info.format.clone(),
            quality: info.quality,
            bitrate: info.bitrate,
            size: info.size,
            duration_ms: (dur_ms > 0).then_some(dur_ms),
            gain_mb: info.gain_mb,
        });
        let gain = self.track_gain(info.gain_mb);
        log::debug!(
            "{}: loudness gain {:?} mB -> x{gain:.2}",
            track.name,
            info.gain_mb
        );
        let generation = backend.load(LoadRequest {
            url: info.url.clone(),
            size: (info.size > 0).then_some(info.size),
            format: Some(info.format.clone()),
            duration,
            autoplay,
            start_at,
            headers: info.headers.clone(),
            range_start: Duration::from_millis(info.range_start_ms.unwrap_or(0)),
            range_end: info.range_end_ms.map(Duration::from_millis),
            cache_key,
            cache_meta,
            gain,
        });
        self.current_stream = Some(info);
        self.loaded_generation = Some(generation);
        self.failures = 0;
    }

    /// Hand the track to an official player (Spotify's embed player).
    fn load_delegated(
        &mut self,
        track: &Track,
        d: DelegatedPlayback,
        start_at: Duration,
        autoplay: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend_for(d.backend) else {
            let msg = t!("state.playback_unsupported", provider = d.backend.name()).into_owned();
            self.status.state = PlaybackState::Error(msg.clone());
            cx.emit(AppEvent::Error(
                t!("state.track_play_failed", name = track.name, error = msg).into_owned(),
            ));
            return;
        };
        if self.active_backend != d.backend {
            self.backend().stop();
            self.active_backend = d.backend;
        }
        self.stream_quality = None;
        let generation = backend.load(LoadRequest {
            url: d.uri,
            size: None,
            format: None,
            duration: Duration::from_millis(track.duration_ms),
            autoplay,
            start_at,
            headers: Vec::new(),
            range_start: Duration::ZERO,
            range_end: None,
            cache_key: None,
            cache_meta: None,
            gain: 1.0,
        });
        self.current_stream = None;
        self.loaded_generation = Some(generation);
        self.failures = 0;
    }

    /// Resolve and load the current track. `QualitySwitch`, `Refresh`, and
    /// `Resume` keep lyrics / comments and continue from `start_at`.
    fn load_current(
        &mut self,
        start_at: Duration,
        autoplay: bool,
        kind: LoadKind,
        cx: &mut Context<Self>,
    ) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        self.play_token += 1;
        let token = self.play_token;
        self.loaded_generation = None;
        self.prefetching = None;
        // Optimistic: show the new track immediately.
        self.status = Status {
            state: PlaybackState::Loading,
            position: start_at,
            duration: Duration::from_millis(track.duration_ms),
            ..Default::default()
        };
        if kind == LoadKind::Fresh {
            self.stream_refreshed = false;
            self.lyrics = Load::Loading;
            self.chapters.clear();
            if self.now_tab == NowTab::Chapters {
                self.now_tab = NowTab::Lyrics;
            }
            self.stream_quality = None;
            self.track_qualities = None;
            self.record_recent(&track);
            self.comment_view = CommentView::Hot;
            self.load_track_social(token, &track, cx);
            self.save_playback_queue();
        } else {
            self.save_playback();
        }
        cx.notify();

        let quality = self.settings.quality;
        let cache_key = (track.key.provider != ProviderId::Local)
            .then(|| mono_audio::cache_key(track.key.provider, track.id(), quality));

        // Fast path 1: completed audio file already on disk (instant replay).
        if kind != LoadKind::Refresh
            && let Some(key) = &cache_key
            && let Some(hit) = self.audio_cache.lookup(key)
        {
            log::debug!("playing from disk cache: {}", track.name);
            let info = StreamSource {
                url: hit.path.to_string_lossy().into_owned(),
                headers: Vec::new(),
                expires_at: None,
                bitrate: hit.meta.bitrate,
                size: hit.meta.size,
                format: hit.meta.format,
                trial: false,
                quality: hit.meta.quality,
                range_start_ms: None,
                range_end_ms: None,
                duration_ms: hit.meta.duration_ms,
                gain_mb: hit.meta.gain_mb,
            };
            self.load_into_engine(&track, info, start_at, autoplay, kind, None, cx);
            if kind == LoadKind::Fresh {
                self.load_track_aux(token, &track, cx);
            }
            return;
        }

        // Fast path 2: next-track prefetch already resolved URL & buffered opening bytes.
        let matching_prefetch = (kind != LoadKind::Refresh)
            .then(|| {
                if self.prefetched.as_ref().is_some_and(|p| {
                    p.key == (track.key.clone(), quality) && !p.source.expires_within(30_000)
                }) {
                    self.prefetched.take()
                } else {
                    None
                }
            })
            .flatten();
        if let Some(pre) = matching_prefetch {
            log::debug!("promoting prefetched track: {}", track.name);
            let ck = (!pre.source.trial).then_some(pre.cache_key);
            self.load_into_engine(&track, pre.source, start_at, autoplay, kind, ck, cx);
            if kind == LoadKind::Fresh {
                self.load_track_aux(token, &track, cx);
            }
            return;
        }

        // Any other prefetch is now stale.
        self.clear_prefetch();

        let Some(p) = self.provider(track.key.provider) else {
            self.status.state = PlaybackState::Error(t!("state.source_unavailable").into_owned());
            cx.emit(AppEvent::Error(
                t!(
                    "state.play_unsupported",
                    provider = track.key.provider.name()
                )
                .into_owned(),
            ));
            return;
        };
        let id = track.id().to_string();
        let track_meta = track.clone();
        let p2 = p.clone();
        self.io(
            cx,
            async move { p2.stream(&id, quality).await },
            move |this, res, cx| {
                let track = track_meta;
                if this.play_token != token {
                    return;
                }
                let info = match res {
                    // A preview clip or no copyright here: look for the same
                    // recording on another platform before settling.
                    Ok(PlaybackRoute::Stream(info)) if info.trial && kind == LoadKind::Fresh => {
                        this.play_substitute(token, track, Ok(info), start_at, autoplay, cx);
                        return;
                    }
                    Ok(PlaybackRoute::Stream(info)) => info,
                    Ok(PlaybackRoute::Delegated(d)) => {
                        this.load_delegated(&track, d, start_at, autoplay, cx);
                        return;
                    }
                    Err(e) if kind == LoadKind::Fresh && !mono_core::is_session_expired(&e) => {
                        this.play_substitute(
                            token,
                            track,
                            Err(e.to_string()),
                            start_at,
                            autoplay,
                            cx,
                        );
                        return;
                    }
                    Err(e) => {
                        this.on_stream_failed(&track, e.to_string(), kind, cx);
                        return;
                    }
                };
                let ck = if info.trial { None } else { cache_key };
                this.load_into_engine(&track, info, start_at, autoplay, kind, ck, cx);
            },
        );

        if kind == LoadKind::Fresh {
            self.load_track_aux(token, &track, cx);
        }
    }

    fn on_stream_failed(
        &mut self,
        track: &Track,
        error: String,
        kind: LoadKind,
        cx: &mut Context<Self>,
    ) {
        self.status.state = PlaybackState::Error(error.clone());
        cx.emit(AppEvent::Error(
            t!("state.track_play_failed", name = track.name, error = error).into_owned(),
        ));
        self.failures += 1;
        if kind == LoadKind::Fresh && self.failures < 3 && self.queue.len() > 1 {
            self.next(cx);
        }
    }

    /// The track can't be played in full on its own platform (no copyright,
    /// or only a VIP preview): play the same recording from another signed-in
    /// platform instead. `fallback` is the preview stream, or the error, to
    /// use when no platform has it.
    fn play_substitute(
        &mut self,
        token: u64,
        track: Track,
        fallback: Result<StreamSource, String>,
        start_at: Duration,
        autoplay: bool,
        cx: &mut Context<Self>,
    ) {
        let candidates: Vec<(ProviderId, Arc<dyn MusicProvider>)> = SUBSTITUTE_ORDER
            .into_iter()
            .filter(|pid| *pid != track.key.provider)
            .filter_map(|pid| {
                let a = self.accounts.get(&pid)?;
                (a.user.is_some() && !a.expired).then(|| (pid, a.provider.clone()))
            })
            .collect();
        if candidates.is_empty() {
            self.settle_without_substitute(track, fallback, start_at, autoplay, cx);
            return;
        }
        let quality = self.settings.quality;
        let target = track.clone();
        self.io(
            cx,
            async move { anyhow::Ok(find_substitute(&target, candidates, quality).await) },
            move |this, found, cx| {
                if this.play_token != token {
                    return;
                }
                let Some((alt, route)) = found.ok().flatten() else {
                    this.settle_without_substitute(track, fallback, start_at, autoplay, cx);
                    return;
                };
                log::info!(
                    "playing {} from {} instead of {}",
                    track.name,
                    alt.key.provider.name(),
                    track.key.provider.name()
                );
                cx.emit(AppEvent::Notify(
                    t!("state.substituted", provider = alt.key.provider.name()).into_owned(),
                ));
                match route {
                    // No disk cache: the cache key names the original platform.
                    PlaybackRoute::Stream(info) => this.load_into_engine(
                        &track,
                        info,
                        start_at,
                        autoplay,
                        LoadKind::Fresh,
                        None,
                        cx,
                    ),
                    PlaybackRoute::Delegated(d) => {
                        this.load_delegated(&track, d, start_at, autoplay, cx)
                    }
                }
            },
        );
    }

    fn settle_without_substitute(
        &mut self,
        track: Track,
        fallback: Result<StreamSource, String>,
        start_at: Duration,
        autoplay: bool,
        cx: &mut Context<Self>,
    ) {
        match fallback {
            Ok(preview) => self.load_into_engine(
                &track,
                preview,
                start_at,
                autoplay,
                LoadKind::Fresh,
                None,
                cx,
            ),
            Err(e) => self.on_stream_failed(&track, e, LoadKind::Fresh, cx),
        }
    }

    fn maybe_prefetch_next(&mut self, cx: &mut Context<Self>) {
        if self.status.state != PlaybackState::Playing {
            return;
        }
        let dur = self.status.duration;
        if dur < Duration::from_secs(12) {
            return;
        }
        let rem = dur.saturating_sub(self.status.position);
        let past_three_quarters = self.status.position >= dur.mul_f32(0.75);
        if rem > PREFETCH_REMAINING && !past_three_quarters {
            return;
        }
        let Some(next) = self.queue.peek_next(true).cloned() else {
            return;
        };
        if next.key.provider == ProviderId::Local {
            return;
        }
        if self.current_track().is_some_and(|c| c.key == next.key) {
            return;
        }
        let quality = self.settings.quality;
        let key = (next.key.clone(), quality);
        let ck = mono_audio::cache_key(next.key.provider, next.id(), quality);
        if self.audio_cache.lookup(&ck).is_some() {
            return;
        }
        if self
            .prefetched
            .as_ref()
            .is_some_and(|p| p.key == key && !p.source.expires_within(60_000))
        {
            return;
        }
        if self.prefetching.as_ref() == Some(&key) {
            return;
        }
        let Some(p) = self.provider(next.key.provider) else {
            return;
        };

        self.prefetching = Some(key.clone());
        let id = next.id().to_string();
        let next_dur = next.duration_ms;
        self.io(
            cx,
            async move { p.stream(&id, quality).await },
            move |this, res, _| {
                if this.prefetching.as_ref() != Some(&key) {
                    return;
                }
                this.prefetching = None;
                let Ok(PlaybackRoute::Stream(info)) = res else {
                    return;
                };
                if info.trial {
                    return;
                }
                let dur_ms = if next_dur > 0 {
                    next_dur
                } else {
                    info.duration_ms.unwrap_or(0)
                };
                let cache_meta = Some(CachedAudioMeta {
                    format: info.format.clone(),
                    quality: info.quality,
                    bitrate: info.bitrate,
                    size: info.size,
                    duration_ms: (dur_ms > 0).then_some(dur_ms),
                    gain_mb: info.gain_mb,
                });
                if let Some(backend) = this.backend_for(BackendKind::Engine) {
                    backend.prefetch(PrefetchRequest {
                        cache_key: ck.clone(),
                        url: info.url.clone(),
                        size: (info.size > 0).then_some(info.size),
                        headers: info.headers.clone(),
                        cache_meta,
                        limit_bytes: DEFAULT_PREFETCH_BYTES,
                    });
                }
                this.prefetched = Some(PrefetchedStream {
                    key,
                    cache_key: ck,
                    source: info,
                });
                log::debug!("prefetched next track stream: {}", next.name);
            },
        );
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        self.check_sleep_timer(cx);
        let Some(generation) = self.loaded_generation else {
            let dev = self.backend().status().output_device;
            if dev != self.status.output_device {
                self.status.output_device = dev;
                cx.notify();
            }
            return;
        };
        // Events first: they decide auto-advance and URL refresh.
        let mut ended = false;
        for event in self.backend().drain_events() {
            match event {
                PlaybackEvent::Ended(g) if g == generation => ended = true,
                PlaybackEvent::Failed {
                    generation: g,
                    error,
                    expired,
                } if g == generation => {
                    let stale = expired
                        || self
                            .current_stream
                            .as_ref()
                            .is_some_and(|st| st.expires_within(0));
                    if stale && !self.stream_refreshed {
                        // Signed URL expired: get a new one, keep the position.
                        log::info!("stream URL expired, refreshing: {error}");
                        self.stream_refreshed = true;
                        let at = self.status.position;
                        let autoplay = self.status.state != PlaybackState::Paused;
                        self.load_current(at, autoplay, LoadKind::Refresh, cx);
                        return;
                    }
                    self.status.state = PlaybackState::Error(error.clone());
                    self.loaded_generation = None;
                    cx.emit(AppEvent::Error(error));
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        if ended && self.sleep == SleepTimer::AfterTrack {
            // Sleep timer "after this track": stop instead of advancing.
            self.clear_current_position();
            self.sleep = SleepTimer::Off;
            self.status.state = PlaybackState::Ended;
            self.save_playback();
            cx.emit(AppEvent::Notify(t!("sleep.done").into_owned()));
            cx.notify();
            return;
        }
        if ended {
            self.clear_current_position();
            if self.queue.advance(true).is_some() {
                self.start_current(cx);
            } else {
                self.status.state = PlaybackState::Ended;
                self.save_playback();
            }
            cx.notify();
            return;
        }

        let s = self.backend().status();
        if s.generation != generation {
            return;
        }
        let changed = s.state != self.status.state
            || s.output_device != self.status.output_device
            || s.position.as_millis() / 100 != self.status.position.as_millis() / 100
            || (s.buffered - self.status.buffered).abs() > 0.01;
        if !changed {
            return;
        }
        // Keep the metadata duration if the decoder doesn't know it.
        let duration = self.status.duration;
        self.status = s;
        if self.status.duration.is_zero() {
            self.status.duration = duration;
        }
        if self.status.state == PlaybackState::Playing {
            self.maybe_extend_queue(cx);
            self.maybe_prefetch_next(cx);
            if self.last_playback_save.elapsed() >= PLAYBACK_SAVE_INTERVAL {
                self.save_playback();
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ likes

    pub fn is_liked(&self, track: &Track) -> bool {
        self.accounts
            .get(&track.key.provider)
            .is_some_and(|a| a.liked.contains(&a.provider.like_key(track.id())))
    }

    pub fn toggle_like(&mut self, track: &Track, cx: &mut Context<Self>) {
        let pid = track.key.provider;
        let requires_login = self.provider_caps(pid).requires_login;
        let Some(account) = self
            .accounts
            .get_mut(&pid)
            .filter(|a| !requires_login || a.user.is_some())
        else {
            cx.emit(AppEvent::Error(
                t!("state.login_required_provider", provider = pid.name()).into_owned(),
            ));
            return;
        };
        let id = track.id().to_string();
        let like_key = account.provider.like_key(&id);
        let like = !account.liked.contains(&like_key);
        // Optimistic update.
        if like {
            account.liked.insert(like_key.clone());
        } else {
            account.liked.remove(&like_key);
        }
        let p = account.provider.clone();
        // Keep the "liked songs" page in sync without a refetch.
        if let Some(liked) = account
            .liked_playlist()
            .map(|p| Route::Playlist(pid, p.id.clone()))
            && let Some(Load::Ready(page)) = self.pages.get_mut(&liked)
        {
            let mut tracks = (*page.tracks).clone();
            if like {
                tracks.retain(|t| p.like_key(t.id()) != like_key);
                tracks.insert(0, track.clone());
            } else {
                tracks.retain(|t| p.like_key(t.id()) != like_key);
            }
            page.tracks = Arc::new(tracks);
        }
        cx.notify();

        let rollback_key = like_key;
        self.io(
            cx,
            async move { p.set_liked(&id, like).await },
            move |this, res, cx| match res {
                Ok(()) => {
                    if pid == ProviderId::Bilibili {
                        // Persist the "Mono" folder id when created on first like.
                        this.persist_session(pid);
                    }
                    if pid != ProviderId::Local
                        && let Some(a) = this.accounts.get(&pid)
                    {
                        let liked: Vec<String> = a.liked.iter().cloned().collect();
                        let _ = this.db.save_collection(pid, "liked", &liked);
                        if let Some(liked_route) = a
                            .liked_playlist()
                            .map(|p| Route::Playlist(pid, p.id.clone()))
                            && let Some(Load::Ready(page)) = this.pages.get(&liked_route)
                            && let Some((p, cache_key)) = route_cache_key(&liked_route)
                        {
                            let _ = this
                                .db
                                .save_page(&cache_key, p, &CachedTrackPage::from(page));
                        }
                    }
                }
                Err(e) => {
                    if let Some(a) = this.accounts.get_mut(&pid) {
                        if like {
                            a.liked.remove(&rollback_key);
                        } else {
                            a.liked.insert(rollback_key);
                        }
                    }
                    cx.emit(AppEvent::Error(
                        t!("state.action_failed", error = e).into_owned(),
                    ));
                }
            },
        );
    }

    // ---------------------------------------------------------- local library

    pub fn add_local_folders(&mut self, folders: Vec<PathBuf>, cx: &mut Context<Self>) {
        if folders.is_empty() {
            return;
        }
        self.local_folders = self.local.add_folders(folders);
        cx.emit(AppEvent::Notify(
            t!("state.local_folder_added").into_owned(),
        ));
        self.rescan_local(cx);
        cx.notify();
    }

    pub fn remove_local_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.local_folders = self.local.remove_folder(&folder);
        cx.emit(AppEvent::Notify(
            t!("state.local_folder_removed").into_owned(),
        ));
        self.rescan_local(cx);
        cx.notify();
    }

    pub fn rescan_local(&mut self, cx: &mut Context<Self>) {
        if self.local_scanning {
            return;
        }
        self.local_scanning = true;
        let local = self.local.clone();
        self.io(
            cx,
            async move {
                let count = tokio::task::spawn_blocking(move || local.rescan_blocking()).await?;
                Ok(count)
            },
            |this, res, cx| {
                this.local_scanning = false;
                match res {
                    Ok(count) => {
                        this.local_track_count = count;
                        this.invalidate_local_pages(cx);
                        this.sync_local_account(cx);
                        if this.loaded_generation.is_none()
                            && this
                                .current_track()
                                .is_some_and(|t| t.key.provider == ProviderId::Local)
                        {
                            this.restore_track_metadata(cx);
                        }
                        this.start_local_enrichment(cx);
                    }
                    Err(e) => cx.emit(AppEvent::Error(
                        t!("state.local_scan_failed", error = e).into_owned(),
                    )),
                }
            },
        );
        cx.notify();
    }

    fn invalidate_local_pages(&mut self, cx: &mut Context<Self>) {
        self.pages.retain(|r, _| {
            !matches!(
                r,
                Route::Playlist(ProviderId::Local, _)
                    | Route::Album(ProviderId::Local, _)
                    | Route::Artist(ProviderId::Local, _)
            )
        });
        self.searches
            .retain(|(pid, _, _), _| *pid != ProviderId::Local);
        self.artist_albums
            .retain(|(pid, _), _| *pid != ProviderId::Local);
        let cur = self.route.clone();
        if matches!(
            cur,
            Route::Playlist(ProviderId::Local, _)
                | Route::Album(ProviderId::Local, _)
                | Route::Artist(ProviderId::Local, _)
        ) {
            self.ensure_loaded(&cur, true, cx);
        }
    }

    fn sync_local_account(&mut self, cx: &mut Context<Self>) {
        self.local_playlists = self.local.custom_playlists();
        let Some(p) = self.provider(ProviderId::Local) else {
            return;
        };
        let p2 = p.clone();
        self.io(
            cx,
            async move { p2.user_playlists("local").await },
            |this, res, _| {
                if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&ProviderId::Local)) {
                    a.playlists = list;
                }
            },
        );
        let p3 = p.clone();
        self.io(
            cx,
            async move { p3.liked_track_ids("local").await },
            |this, res, _| {
                if let (Ok(ids), Some(a)) = (res, this.accounts.get_mut(&ProviderId::Local)) {
                    a.liked = ids.into_iter().collect();
                }
            },
        );
        self.reload_collections(ProviderId::Local, p, cx);
    }

    /// Background online enrichment for local tracks missing cover or lyrics.
    /// Results are cached in Mono's data directory; user music files are never modified.
    fn start_local_enrichment(&mut self, cx: &mut Context<Self>) {
        if self.local_enriching {
            return;
        }
        let missing = self.local.tracks_needing_enrichment();
        if missing.is_empty() {
            return;
        }
        // Order online providers: primary online provider first, then others.
        let mut online: Vec<Arc<dyn MusicProvider>> = Vec::new();
        if let Some(p) = self.provider(self.primary())
            && p.capabilities().requires_login
        {
            online.push(p);
        }
        for (&pid, acc) in &self.accounts {
            if pid != self.primary() && acc.provider.capabilities().requires_login {
                online.push(acc.provider.clone());
            }
        }
        if online.is_empty() {
            return;
        }

        self.local_enriching = true;
        let local = self.local.clone();
        self.io(
            cx,
            async move {
                let mut enriched_count = 0usize;
                for (track, need_cover, need_lyrics) in missing {
                    let artist = track.artist_names();
                    let query = if artist.is_empty() || artist == "未知歌手" {
                        track.name.clone()
                    } else {
                        format!("{} {}", track.name, artist)
                    };
                    let mut matched_cover: Option<String> = None;
                    let mut matched_lrc: Option<String> = None;
                    let mut matched_tr: Option<String> = None;

                    for provider in &online {
                        let Ok(page) = provider.search(&query, SearchKind::Tracks, 0, 5).await
                        else {
                            continue;
                        };
                        let SearchResults::Tracks(candidates) = page.results else {
                            continue;
                        };
                        let Some(best) = pick_best_online_match(&track, &candidates) else {
                            continue;
                        };
                        if need_cover && matched_cover.is_none() {
                            matched_cover = best.album.cover_url.clone();
                        }
                        if need_lyrics
                            && matched_lrc.is_none()
                            && let Ok(lyrics) = provider.lyrics(best.id()).await
                            && !lyrics.is_empty()
                        {
                            let (lrc, tr) = serialize_lyrics_lrc(&lyrics);
                            matched_lrc = Some(lrc);
                            matched_tr = tr;
                        }
                        if (!need_cover || matched_cover.is_some())
                            && (!need_lyrics || matched_lrc.is_some())
                        {
                            break;
                        }
                    }

                    if matched_cover.is_some() || matched_lrc.is_some() {
                        enriched_count += 1;
                    }
                    local.save_enrichment(track.id(), matched_cover, matched_lrc, matched_tr);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Ok(enriched_count)
            },
            |this, res, cx| {
                this.local_enriching = false;
                if let Ok(n) = res
                    && n > 0
                {
                    this.invalidate_local_pages(cx);
                    this.sync_local_account(cx);
                    cx.emit(AppEvent::Notify(
                        t!("state.local_enriched", count = n).into_owned(),
                    ));
                }
            },
        );
    }

    pub fn rename_local_playlist(
        &mut self,
        id: String,
        new_name: String,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.local.rename_playlist(&id, &new_name)?;
        self.invalidate_local_pages(cx);
        self.sync_local_account(cx);
        cx.emit(AppEvent::Notify(
            t!("state.playlist_renamed", name = new_name.trim()).into_owned(),
        ));
        cx.notify();
        Ok(())
    }

    pub fn delete_local_playlist(&mut self, id: String, cx: &mut Context<Self>) {
        if let Err(e) = self.local.delete_playlist(&id) {
            cx.emit(AppEvent::Error(
                t!("state.delete_failed", error = e).into_owned(),
            ));
            return;
        }
        if self.route == Route::Playlist(ProviderId::Local, id.clone()) {
            self.route = Route::Playlist(ProviderId::Local, LOCAL_ALL_ID.into());
            self.ensure_loaded(&self.route.clone(), true, cx);
            cx.emit(AppEvent::Navigated);
        }
        self.invalidate_local_pages(cx);
        self.sync_local_account(cx);
        cx.emit(AppEvent::Notify(
            t!("state.local_playlist_deleted").into_owned(),
        ));
        cx.notify();
    }

    pub fn add_track_to_local_playlist(
        &mut self,
        playlist_id: &str,
        track_id: &str,
        cx: &mut Context<Self>,
    ) {
        let pl_name = self
            .local_playlists
            .iter()
            .find(|p| p.id == playlist_id)
            .map(|p| p.name.clone());
        match self.local.add_track_to_playlist(playlist_id, track_id) {
            Ok(true) => {
                self.invalidate_local_pages(cx);
                self.sync_local_account(cx);
                let msg = match pl_name {
                    Some(name) => t!("state.added_to_playlist", name = name).into_owned(),
                    None => t!("state.added_to_local_playlist").into_owned(),
                };
                cx.emit(AppEvent::Notify(msg));
            }
            Ok(false) => {
                cx.emit(AppEvent::Notify(
                    t!("state.already_in_playlist").into_owned(),
                ));
            }
            Err(e) => cx.emit(AppEvent::Error(
                t!("state.add_failed", error = e).into_owned(),
            )),
        }
        cx.notify();
    }

    pub fn remove_track_from_local_playlist(
        &mut self,
        playlist_id: &str,
        track_id: &str,
        cx: &mut Context<Self>,
    ) {
        match self.local.remove_track_from_playlist(playlist_id, track_id) {
            Ok(()) => {
                self.invalidate_local_pages(cx);
                self.sync_local_account(cx);
                cx.emit(AppEvent::Notify(
                    t!("state.removed_from_local_playlist").into_owned(),
                ));
            }
            Err(e) => cx.emit(AppEvent::Error(
                t!("state.remove_failed", error = e).into_owned(),
            )),
        }
        cx.notify();
    }

    pub fn is_custom_local_playlist(id: &str) -> bool {
        id != LOCAL_ALL_ID && id != LOCAL_LIKED_ID
    }
}

fn pick_best_online_match<'a>(local: &Track, candidates: &'a [Track]) -> Option<&'a Track> {
    let norm = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(|c| c.to_lowercase())
            .collect::<String>()
    };
    let target_name = norm(&local.name);
    candidates
        .iter()
        .max_by_key(|c| {
            let mut score = 0i32;
            let cname = norm(&c.name);
            if cname == target_name {
                score += 50;
            } else if cname.contains(&target_name) || target_name.contains(&cname) {
                score += 20;
            }
            let local_artist = norm(&local.artist_names());
            let cand_artist = norm(&c.artist_names());
            if !local_artist.is_empty()
                && local_artist != "未知歌手"
                && (cand_artist.contains(&local_artist) || local_artist.contains(&cand_artist))
            {
                score += 30;
            }
            if local.duration_ms > 0 && c.duration_ms > 0 {
                let diff = local.duration_ms.abs_diff(c.duration_ms);
                if diff <= 3_000 {
                    score += 20;
                } else if diff <= 12_000 {
                    score += 8;
                } else if diff > 45_000 {
                    score -= 25;
                }
            }
            score
        })
        .filter(|c| {
            let cname = norm(&c.name);
            cname == target_name || cname.contains(&target_name) || target_name.contains(&cname)
        })
}

/// Stricter cross-platform matcher used to upgrade line-level LRC lyrics to
/// word-by-word QRC/YRC: requires matching title, artist (when known), version
/// flags (live/instrumental/remix), and close duration (<= 5s) so syllable
/// timestamps stay accurately synced with the playing audio.
/// A lyrics source for `target` on another platform: a strict match, or the
/// exact same title with a duration within two seconds (catches artist names
/// written differently, e.g. 周杰倫 / 周杰伦 / Jay Chou).
fn pick_lyric_fallback<'a>(target: &Track, candidates: &'a [Track]) -> Option<&'a Track> {
    if let Some(t) = pick_strict_lyric_match(target, candidates) {
        return Some(t);
    }
    if target.duration_ms == 0 {
        return None;
    }
    let norm = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(|c| c.to_lowercase())
            .collect::<String>()
    };
    let name = norm(&target.name);
    candidates.iter().find(|c| {
        norm(&c.name) == name
            && c.duration_ms > 0
            && c.duration_ms.abs_diff(target.duration_ms) <= 2_000
    })
}

/// Platforms tried, in order, for a track its own platform can't play.
/// Mono's own engine first; Spotify (official embed player) last.
const SUBSTITUTE_ORDER: [ProviderId; 4] = [
    ProviderId::NetEase,
    ProviderId::QqMusic,
    ProviderId::YouTubeMusic,
    ProviderId::Spotify,
];

/// The same recording of `target` on one of `providers`, with a full-length
/// stream: same title, artist, version and duration (within 5 s).
async fn find_substitute(
    target: &Track,
    providers: Vec<(ProviderId, Arc<dyn MusicProvider>)>,
    quality: Quality,
) -> Option<(Track, PlaybackRoute)> {
    if target.duration_ms == 0 {
        return None;
    }
    let query = match target.artists.first() {
        Some(a) => format!("{} {}", target.name, a.name),
        None => target.name.clone(),
    };
    for (pid, provider) in providers {
        let Ok(page) = provider.search(&query, SearchKind::Tracks, 0, 10).await else {
            continue;
        };
        let SearchResults::Tracks(found) = page.results else {
            continue;
        };
        let mut matches: Vec<&Track> = found
            .iter()
            .filter(|c| c.duration_ms > 0)
            .filter(|c| pick_strict_lyric_match(target, std::slice::from_ref(*c)).is_some())
            .collect();
        // Tracks that don't need a VIP account first.
        matches.sort_by_key(|c| c.vip);
        for cand in matches.into_iter().take(3) {
            match provider.stream(cand.id(), quality).await {
                Ok(PlaybackRoute::Stream(info)) if !info.trial => {
                    return Some((cand.clone(), PlaybackRoute::Stream(info)));
                }
                Ok(route @ PlaybackRoute::Delegated(_)) => return Some((cand.clone(), route)),
                Ok(_) => log::debug!("substitute on {}: preview only", pid.name()),
                Err(e) => log::debug!("substitute on {}: {e}", pid.name()),
            }
        }
    }
    None
}

fn pick_strict_lyric_match<'a>(target: &Track, candidates: &'a [Track]) -> Option<&'a Track> {
    let norm = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(|c| c.to_lowercase())
            .collect::<String>()
    };
    let version_flags = |s: &str| -> u8 {
        let low = s.to_lowercase();
        let mut bits = 0u8;
        if low.contains("live") || low.contains("现场") {
            bits |= 1;
        }
        if low.contains("伴奏") || low.contains("instrumental") || low.contains("off vocal") {
            bits |= 2;
        }
        if low.contains("remix")
            || low.contains("dj")
            || low.contains("翻唱")
            || low.contains("cover")
        {
            bits |= 4;
        }
        bits
    };
    let target_name = norm(&target.name);
    let target_artist = norm(&target.artist_names());
    let target_flags = version_flags(&target.name);

    candidates
        .iter()
        .filter(|c| {
            let cname = norm(&c.name);
            if !(cname == target_name
                || cname.starts_with(&target_name)
                || target_name.starts_with(&cname))
            {
                return false;
            }
            if version_flags(&c.name) != target_flags {
                return false;
            }
            if target.duration_ms > 0
                && c.duration_ms > 0
                && target.duration_ms.abs_diff(c.duration_ms) > 5_000
            {
                return false;
            }
            if !target_artist.is_empty() && target_artist != "未知歌手" {
                let cand_artist = norm(&c.artist_names());
                let any_artist_match = target.artists.iter().any(|ta| {
                    let tn = norm(&ta.name);
                    !tn.is_empty() && (cand_artist.contains(&tn) || tn.contains(&cand_artist))
                });
                if !any_artist_match {
                    return false;
                }
            }
            true
        })
        .max_by_key(|c| {
            let mut score = 0i32;
            let cname = norm(&c.name);
            if cname == target_name {
                score += 60;
            } else {
                score += 20;
            }
            if target.duration_ms > 0 && c.duration_ms > 0 {
                let diff = target.duration_ms.abs_diff(c.duration_ms);
                score += 20 - (diff / 250) as i32;
            }
            score
        })
}

fn serialize_lyrics_lrc(lyrics: &Lyrics) -> (String, Option<String>) {
    let fmt_stamp = |ms: u64| {
        let mins = ms / 60_000;
        let secs = (ms % 60_000) / 1000;
        let centis = (ms % 1000) / 10;
        format!("[{mins:02}:{secs:02}.{centis:02}]")
    };
    let mut lrc = String::new();
    let mut tr = String::new();
    for line in &lyrics.lines {
        let stamp = fmt_stamp(line.time_ms);
        lrc.push_str(&stamp);
        lrc.push_str(&line.text);
        lrc.push('\n');
        if let Some(t) = &line.translation {
            tr.push_str(&stamp);
            tr.push_str(t);
            tr.push('\n');
        }
    }
    let tr_opt = (!tr.is_empty()).then_some(tr);
    (lrc, tr_opt)
}

#[cfg(test)]
mod settings_tests {
    use super::Settings;

    #[test]
    fn missing_language_defaults_to_auto() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.language, crate::i18n::Language::Auto);
    }

    #[test]
    fn language_round_trips_through_settings() {
        let settings: Settings = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
        assert_eq!(settings.language, crate::i18n::Language::En);
        let text = serde_json::to_string(&settings).unwrap();
        assert!(text.contains(r#""language":"en""#));
    }
}
