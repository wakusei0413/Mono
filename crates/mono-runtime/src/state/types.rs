//! Shared data types, routes, settings, and page models owned by [super::AppState].

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use mono_audio::{DEFAULT_CACHE_LIMIT_MB, EqConfig, OutputMode};
use mono_core::{
    AlbumSummary, ArtistSummary, Capability, MusicProvider, PlayMode, PlaylistSummary, ProviderId,
    Quality, ReplayGainMode, StreamSource, Track, TrackKey, UserProfile,
};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

pub(super) fn session_file(id: ProviderId) -> String {
    format!("{}-session.json", id.key())
}

pub(super) fn route_cache_key(route: &Route) -> Option<(ProviderId, String)> {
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
    /// Mono's own cross-platform hybrid playlist (stored locally in SQLite).
    HybridPlaylist(String),
    /// Locally recorded play history.
    Recent,
}

impl Route {
    /// Exhaustive mapping to the cross-platform [`mono_contract::ScreenId`].
    /// Adding a new route forces updating the shared contract and all frontends.
    pub fn screen_id(&self) -> mono_contract::ScreenId {
        use mono_contract::ScreenId;
        match self {
            Route::Home => ScreenId::Home,
            Route::Daily(_) => ScreenId::Daily,
            Route::Radio(_) => ScreenId::Radio,
            Route::Playlist(_, _) => ScreenId::Playlist,
            Route::Charts => ScreenId::Charts,
            Route::Search(_) => ScreenId::Search,
            Route::Album(_, _) => ScreenId::Album,
            Route::Artist(_, _) => ScreenId::Artist,
            Route::Playlists => ScreenId::Playlists,
            Route::SavedAlbums => ScreenId::SavedAlbums,
            Route::FollowedArtists => ScreenId::FollowedArtists,
            Route::HybridPlaylist(_) => ScreenId::HybridPlaylist,
            Route::Recent => ScreenId::Recent,
        }
    }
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
pub(super) struct CachedTrackPage {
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
    Hybrid {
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
            PageSubtitle::Hybrid { count } => {
                t!("page.hybrid_subtitle", count = track_count(*count)).into_owned()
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
    pub sidebar_right: bool,
    pub library_extensions: Vec<(String, String)>,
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
    /// Register system-wide global media hotkeys.
    pub global_hotkeys: bool,
    /// User-changed global hotkeys (action key -> hotkey string, empty = cleared).
    /// Actions without an entry use the frontend's default.
    pub hotkey_bindings: BTreeMap<String, String>,
    /// Disk budget for cached audio streams in MiB (0 disables caching).
    pub audio_cache_mb: u64,
    /// UI language; `Auto` follows the system language.
    pub language: crate::preferences::Language,
    /// Preferred Velopack release channel (`Stable` or `Nightly`).
    pub update_channel: crate::preferences::UpdateChannel,
    /// Check GitHub Releases automatically on startup and periodically in the background.
    pub auto_check_updates: bool,
    /// Launch Mono automatically at Windows sign-in (registry Run key).
    pub auto_start: bool,
    /// Offer Mono in Explorer's "Open with" for the audio formats it plays.
    pub file_associations: bool,
    /// Make Mono the default player for those formats where Windows allows it.
    pub default_player: bool,
    /// The one-time takeover of the default player on first launch is done.
    pub default_player_initialized: bool,
    /// Silently download background-detected updates and stage them for install.
    pub auto_update: bool,
    /// Show lyric translations on the full now-playing page.
    pub show_lyric_translation: bool,
    /// Show romanization / transliteration (romaji) on the now-playing page.
    pub show_lyric_romaji: bool,
    /// Playback speed multiplier (1.0 = normal, pitch-preserving).
    pub speed: f32,
    /// Preferred WASAPI/Shared audio output device name (`None` = follow system default).
    pub output_device: Option<String>,
    /// Preferred ASIO driver name (`None` = first installed ASIO driver).
    pub asio_device: Option<String>,
    /// Active audio driver delivery mode (`Shared`, `WasapiExclusive`, `Asio`).
    pub output_mode: OutputMode,
    /// Legacy flag kept for backwards-compatible deserialization of older settings.
    pub wasapi_exclusive: bool,
    /// Crossfade duration in milliseconds (`0` = sample-accurate gapless playback).
    pub crossfade_ms: u32,
    /// ReplayGain loudness mode (`Off`, `Track`, `Album`).
    pub replay_gain_mode: ReplayGainMode,
    /// Automatically substitute a local lossless file when playing an online track.
    pub prefer_local_lossless: bool,
    /// Active 10-band Parametric EQ configuration.
    pub eq: EqConfig,
    /// Per-output-device saved EQ profiles (keyed by device name).
    pub device_eq_profiles: BTreeMap<String, EqConfig>,
    /// Automatically switch EQ profile when the active output device changes.
    pub auto_switch_device_eq: bool,
    /// Visual appearance, colors, typography, and scroll/lyric motion preferences.
    pub theme: crate::preferences::MonoTheme,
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
            sidebar_right: false,
            library_extensions: Vec::new(),
            primary: ProviderId::NetEase,
            sidebar_toggled: BTreeSet::new(),
            close_to_tray: true,
            global_hotkeys: true,
            hotkey_bindings: BTreeMap::new(),
            audio_cache_mb: DEFAULT_CACHE_LIMIT_MB,
            language: crate::preferences::Language::Auto,
            update_channel: crate::preferences::UpdateChannel::default(),
            auto_check_updates: true,
            auto_start: true,
            file_associations: true,
            default_player: true,
            default_player_initialized: false,
            auto_update: true,
            show_lyric_translation: true,
            show_lyric_romaji: true,
            speed: 1.0,
            output_device: None,
            asio_device: None,
            output_mode: OutputMode::Shared,
            wasapi_exclusive: false,
            crossfade_ms: 0,
            replay_gain_mode: ReplayGainMode::Track,
            prefer_local_lossless: true,
            eq: EqConfig::flat(),
            device_eq_profiles: BTreeMap::new(),
            auto_switch_device_eq: true,
            theme: crate::preferences::MonoTheme::default(),
        }
    }
}

/// Active local lossless file transparently substituted for an online track.
#[derive(Debug, Clone)]
pub struct LocalTakeoverInfo {
    pub local_track_id: String,
    pub file_path: PathBuf,
    pub format: String,
    pub quality: Quality,
    pub bitrate: u64,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
}

/// Next track already pre-loaded into the audio engine for gapless/crossfade handoff.
pub(super) struct QueuedNextTrack {
    pub(super) track: Track,
    pub(super) generation: u64,
    pub(super) source: StreamSource,
    pub(super) takeover: Option<LocalTakeoverInfo>,
}

/// View mode on the Local Music "All Songs" page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LocalLibraryView {
    #[default]
    All,
    Folders,
}

pub(super) struct PrefetchedStream {
    pub(super) key: (TrackKey, Quality),
    pub(super) cache_key: String,
    pub(super) source: StreamSource,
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
    pub(super) fn capability(self) -> Capability {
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

/// When playback should stop by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SleepTimer {
    #[default]
    Off,
    At(Instant),
    /// When the current track ends.
    AfterTrack,
}

/// A station that keeps the queue going (私人 FM, similar songs, autoplay).
#[derive(Debug, Clone)]
pub struct RadioSession {
    pub provider: ProviderId,
    /// `None` for the personal station, else the track it started from.
    pub seed: Option<String>,
}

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

impl AppEvent {
    /// Exhaustive conversion into the serializable cross-platform [`mono_contract::CoreEffect`].
    pub fn to_effect(&self) -> mono_contract::CoreEffect {
        use mono_contract::CoreEffect;
        match self {
            AppEvent::Notify(message) => CoreEffect::Notify {
                message: message.clone(),
            },
            AppEvent::Error(message) => CoreEffect::Error {
                message: message.clone(),
            },
            AppEvent::Navigated => CoreEffect::Navigated,
            AppEvent::LanguageChanged => CoreEffect::LanguageChanged,
            AppEvent::SessionExpired(id) => CoreEffect::SessionExpired {
                provider_key: id.key().to_string(),
            },
            AppEvent::QuitForUpdate => CoreEffect::QuitForUpdate,
        }
    }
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
    pub(super) fn new(provider: Arc<dyn MusicProvider>) -> Self {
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
pub(super) enum LoadKind {
    /// A new track: reset lyrics, qualities, comments.
    Fresh,
    /// Resuming a session-restored track at its saved position (metadata already loaded).
    Resume,
    /// Same track at another quality.
    QualitySwitch,
    /// Same track and quality with a fresh URL (the old one expired).
    Refresh,
}

#[cfg(test)]
mod settings_tests {
    use super::Settings;

    #[test]
    fn missing_language_defaults_to_auto() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.language, crate::preferences::Language::Auto);
    }

    #[test]
    fn startup_and_update_features_are_enabled_by_default() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(settings.auto_start, "launch at sign-in must default to on");
        assert!(
            settings.auto_check_updates,
            "silent background checks must default to on"
        );
        assert!(settings.auto_update, "automatic updates must default to on");
    }

    #[test]
    fn language_round_trips_through_settings() {
        let settings: Settings = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
        assert_eq!(settings.language, crate::preferences::Language::En);
        let text = serde_json::to_string(&settings).unwrap();
        assert!(text.contains(r#""language":"en""#));
    }
}
