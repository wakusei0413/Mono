//! What the app shows besides the player: pages, the library, search, lyrics,
//! comments, the queue and settings. Each part is sent only when it changed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use mono_audio::usb_dac;
use mono_core::{
    AlbumSummary, ArtistSummary, Capability, Chart, ChartSummary, Comment, CommentPage,
    HybridPlaylistRecord, LoginMethod, Lyrics, PlaylistSummary, ProviderId, QrVariant, RankTrend,
    ReplayGainMode, SearchKind, SearchResults, Track, TrackKey, format_count,
};
use mono_provider_local::{LOCAL_ALL_ID, LocalTrackDetails};
use mono_runtime::lyrics_engine::{LyricCharUnit, PreparedLine, PreparedLyrics, has_lyric_content};
use mono_runtime::online;
use mono_runtime::state::HomeItem;
use mono_runtime::state::{
    AppState, Events, Feed, Load, PageSubtitle, PageTitle, Route, SleepTimer, TrackPage,
};

use crate::Session;
use crate::models::{
    AccountItem, AudioQuality, LoadStatus, LoginOptions, ProfileItem, TrackItem, UserItem,
};

/// A page of the app. The app keeps its own back stack of these. `provider`
/// is a platform key such as `netease`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum PageRoute {
    Home,
    Daily {
        provider: String,
    },
    Radio {
        provider: String,
    },
    Liked {
        provider: String,
    },
    Recent,
    Charts,
    Library,
    Playlist {
        provider: String,
        id: String,
    },
    Album {
        provider: String,
        id: String,
    },
    Artist {
        provider: String,
        id: String,
    },
    /// A chart of a platform whose charts are not playlists.
    Chart {
        provider: String,
        id: String,
    },
    /// A playlist of Mono itself, with songs of any platform.
    Hybrid {
        id: String,
    },
    Search {
        keyword: String,
    },
}

impl PageRoute {
    /// `None` while the account data that leads to the page is missing.
    pub(crate) fn resolve(&self, app: &AppState) -> Option<Route> {
        Some(match self {
            Self::Home => Route::Home,
            Self::Daily { provider } => Route::Daily(provider_of(provider)),
            Self::Radio { provider } => Route::Radio(provider_of(provider)),
            Self::Liked { provider } => {
                let liked = provider_of(provider);
                app.feed_routes(Feed::Liked)
                    .into_iter()
                    .find(|(pid, _)| *pid == liked)?
                    .1
            }
            Self::Recent => Route::Recent,
            Self::Charts | Self::Chart { .. } => Route::Charts,
            Self::Library => Route::Playlists,
            Self::Playlist { provider, id } => Route::Playlist(provider_of(provider), id.clone()),
            Self::Album { provider, id } => Route::Album(provider_of(provider), id.clone()),
            Self::Artist { provider, id } => Route::Artist(provider_of(provider), id.clone()),
            Self::Hybrid { id } => Route::HybridPlaylist(id.clone()),
            Self::Search { keyword } => Route::Search(keyword.clone()),
        })
    }

    /// The platform a page belongs to.
    fn provider(&self) -> Option<ProviderId> {
        match self {
            Self::Daily { provider }
            | Self::Radio { provider }
            | Self::Liked { provider }
            | Self::Playlist { provider, .. }
            | Self::Album { provider, .. }
            | Self::Artist { provider, .. }
            | Self::Chart { provider, .. } => Some(provider_of(provider)),
            _ => None,
        }
    }

    fn has_tracks(&self) -> bool {
        !matches!(
            self,
            Self::Home | Self::Charts | Self::Library | Self::Search { .. }
        )
    }
}

/// A playlist, album, artist or chart in a grid or list.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CardItem {
    pub route: PageRoute,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub cover_url: Option<String>,
    pub track_count: u32,
    /// Formatted, e.g. `12.3万`.
    pub play_count: Option<String>,
}

impl From<(ProviderId, &PlaylistSummary)> for CardItem {
    fn from((pid, p): (ProviderId, &PlaylistSummary)) -> Self {
        Self {
            route: PageRoute::Playlist {
                provider: pid.key().into(),
                id: p.id.clone(),
            },
            id: p.id.clone(),
            title: p.name.clone(),
            subtitle: p
                .creator
                .as_ref()
                .map(|c| c.nickname.clone())
                .unwrap_or_default(),
            cover_url: p.cover_url.clone(),
            track_count: p.track_count as u32,
            play_count: (p.play_count > 0).then(|| format_count(p.play_count)),
        }
    }
}

impl From<&HybridPlaylistRecord> for CardItem {
    fn from(p: &HybridPlaylistRecord) -> Self {
        Self {
            route: PageRoute::Hybrid { id: p.id.clone() },
            id: p.id.clone(),
            title: p.name.clone(),
            subtitle: String::new(),
            cover_url: p.tracks.iter().find_map(|t| t.album.cover_url.clone()),
            track_count: p.tracks.len() as u32,
            play_count: None,
        }
    }
}

impl From<(ProviderId, &AlbumSummary)> for CardItem {
    fn from((pid, a): (ProviderId, &AlbumSummary)) -> Self {
        Self {
            route: PageRoute::Album {
                provider: pid.key().into(),
                id: a.id.clone(),
            },
            id: a.id.clone(),
            title: a.name.clone(),
            subtitle: a.artist_name.clone(),
            cover_url: a.cover_url.clone(),
            track_count: a.track_count as u32,
            play_count: None,
        }
    }
}

impl From<(ProviderId, &ArtistSummary)> for CardItem {
    fn from((pid, a): (ProviderId, &ArtistSummary)) -> Self {
        Self {
            route: PageRoute::Artist {
                provider: pid.key().into(),
                id: a.id.clone(),
            },
            id: a.id.clone(),
            title: a.name.clone(),
            subtitle: String::new(),
            cover_url: a.avatar_url.clone(),
            track_count: 0,
            play_count: None,
        }
    }
}

impl From<(ProviderId, &ChartSummary)> for CardItem {
    fn from((pid, c): (ProviderId, &ChartSummary)) -> Self {
        let (provider, id) = (pid.key().to_string(), c.id.clone());
        Self {
            route: if pid.platform().is_some_and(|p| p.charts_are_playlists) {
                PageRoute::Playlist { provider, id }
            } else {
                PageRoute::Chart { provider, id }
            },
            id: c.id.clone(),
            title: c.name.clone(),
            subtitle: c.update_hint.clone().unwrap_or_default(),
            cover_url: c.cover_url.clone(),
            track_count: 0,
            play_count: (c.play_count > 0).then(|| format_count(c.play_count)),
        }
    }
}

fn cards<'a, T: 'a>(pid: ProviderId, items: impl IntoIterator<Item = &'a T>) -> Vec<CardItem>
where
    CardItem: From<(ProviderId, &'a T)>,
{
    items
        .into_iter()
        .map(|item| CardItem::from((pid, item)))
        .collect()
}

fn chart_page(chart: &Chart) -> TrackPage {
    let tracks: Vec<Track> = chart.entries.iter().map(|e| e.track.clone()).collect();
    TrackPage {
        title: PageTitle::Text(chart.summary.name.clone()),
        subtitle: PageSubtitle::Playlist {
            creator: chart.summary.update_hint.clone(),
            count: tracks.len(),
            plays: 0,
        },
        cover_url: chart.summary.cover_url.clone(),
        is_liked_list: false,
        round_cover: false,
        tracks: Arc::new(tracks),
    }
}

fn track_items(tracks: &[Track]) -> Vec<TrackItem> {
    tracks.iter().map(TrackItem::from).collect()
}

/// How a song moved on its chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TrendItem {
    Up { by: u32 },
    Down { by: u32 },
    Same,
    New,
    Surge { percent: u32 },
}

impl From<RankTrend> for TrendItem {
    fn from(t: RankTrend) -> Self {
        match t {
            RankTrend::Up(by) => Self::Up { by },
            RankTrend::Down(by) => Self::Down { by },
            RankTrend::Same => Self::Same,
            RankTrend::New => Self::New,
            RankTrend::Surge(percent) => Self::Surge { percent },
        }
    }
}

/// What a page knows about one of its songs.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TrackNote {
    /// Place of the song in `tracks`.
    pub index: u32,
    /// Percent heard of a song that was not finished.
    pub progress: Option<u8>,
    pub trend: Option<TrendItem>,
}

/// A titled part of the current song.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ChapterItem {
    pub start_ms: u64,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PageState {
    pub route: PageRoute,
    pub status: LoadStatus,
    pub title: String,
    pub subtitle: String,
    pub cover_url: Option<String>,
    pub tracks: Vec<TrackItem>,
    /// Collected or followed; `None` when the page cannot be collected.
    pub collected: Option<bool>,
    /// The user's own playlist: its songs can be removed.
    pub owned: bool,
    /// It can be renamed and deleted.
    pub editable: bool,
    /// Only of the songs that have something to tell.
    pub notes: Vec<TrackNote>,
    /// Albums of an artist page.
    pub albums: Vec<CardItem>,
    pub loading_more: bool,
    pub can_load_more: bool,
}

/// One card of the home feed: a playlist or a song.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HomeEntry {
    pub provider: String,
    pub card: Option<CardItem>,
    pub track: Option<TrackItem>,
}

/// One platform's daily songs, for a deck of covers at the top.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HomeDaily {
    pub provider: String,
    /// Empty until they load.
    pub tracks: Vec<TrackItem>,
}

/// A platform whose part of the page failed to load.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HomeFailure {
    pub provider: String,
    pub status: LoadStatus,
}

/// The home page: an endless feed mixing every platform's recommendations.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HomeState {
    /// The platforms on the page.
    pub platforms: Vec<String>,
    /// A platform has nothing to show yet.
    pub loading: bool,
    pub daily: Vec<HomeDaily>,
    /// Only grows until a refresh.
    pub items: Vec<HomeEntry>,
    pub loading_more: bool,
    pub can_load_more: bool,
    pub failed: Vec<HomeFailure>,
}

#[derive(PartialEq)]
struct SentHome {
    platforms: Vec<ProviderId>,
    loading: bool,
    daily: Vec<(ProviderId, Tracks)>,
    items: Vec<HomeItem>,
    loading_more: bool,
    can_load_more: bool,
    failed: Vec<(ProviderId, String)>,
    /// What went out for `failed`, with the verification pages.
    failures: Vec<HomeFailure>,
}

#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct LibraryState {
    pub provider: String,
    pub liked: Option<CardItem>,
    pub created: Vec<CardItem>,
    pub collected: Vec<CardItem>,
    pub albums: Vec<CardItem>,
    pub artists: Vec<CardItem>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ChartsState {
    pub provider: String,
    /// Every platform with charts.
    pub platforms: Vec<String>,
    pub status: LoadStatus,
    pub charts: Vec<CardItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SearchTab {
    Tracks,
    Playlists,
    Albums,
    Artists,
}

impl From<SearchTab> for SearchKind {
    fn from(tab: SearchTab) -> Self {
        match tab {
            SearchTab::Tracks => Self::Tracks,
            SearchTab::Playlists => Self::Playlists,
            SearchTab::Albums => Self::Albums,
            SearchTab::Artists => Self::Artists,
        }
    }
}

impl From<SearchKind> for SearchTab {
    fn from(kind: SearchKind) -> Self {
        match kind {
            SearchKind::Tracks => Self::Tracks,
            SearchKind::Playlists => Self::Playlists,
            SearchKind::Albums => Self::Albums,
            SearchKind::Artists => Self::Artists,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SearchState {
    /// `None` = every platform, each with its first results.
    pub source: Option<String>,
    pub keyword: String,
    pub tab: SearchTab,
    pub sections: Vec<SearchSection>,
}

/// What one platform found.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SearchSection {
    pub provider: String,
    pub name: String,
    pub status: LoadStatus,
    pub tracks: Vec<TrackItem>,
    pub cards: Vec<CardItem>,
    pub loading_more: bool,
    pub can_load_more: bool,
}

/// A word or syllable: a range of UTF-16 units of its line.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LyricWordItem {
    pub start: u32,
    pub len: u32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LyricLineItem {
    pub start_ms: u64,
    pub text: String,
    /// Empty when the line has no word timing.
    pub words: Vec<LyricWordItem>,
    pub translation: Option<String>,
    pub romaji: Option<String>,
    pub background: Option<String>,
    pub background_words: Vec<LyricWordItem>,
    /// The second voice of a duet, or right-to-left text.
    pub align_end: bool,
    pub rtl: bool,
}

impl From<&PreparedLine> for LyricLineItem {
    fn from(l: &PreparedLine) -> Self {
        let words = |units: &[LyricCharUnit]| {
            units
                .iter()
                .map(|u| LyricWordItem {
                    start: u.utf16_start,
                    len: u.utf16_len,
                })
                .collect()
        };
        Self {
            start_ms: (l.start_sec * 1000.0).round() as u64,
            text: l.text.clone(),
            words: words(&l.units),
            translation: l.translation.clone(),
            romaji: l.romaji.clone(),
            background: l.bg_text.clone(),
            background_words: words(&l.bg_units),
            align_end: l.is_duet_secondary || l.is_rtl,
            rtl: l.is_rtl,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LyricsState {
    pub status: LoadStatus,
    /// Drawn by the stage; empty when there is nothing to sing.
    pub lines: Vec<LyricLineItem>,
    /// Added to the position before looking up a line.
    pub offset_ms: i64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CommentItem {
    pub id: String,
    pub nickname: String,
    pub avatar_url: Option<String>,
    pub content: String,
    pub time_ms: u64,
    pub liked_count: u64,
    pub liked: bool,
    pub location: Option<String>,
    pub reply_to: Option<String>,
}

impl From<&Comment> for CommentItem {
    fn from(c: &Comment) -> Self {
        Self {
            id: c.id.clone(),
            nickname: c.user.nickname.clone(),
            avatar_url: c.user.avatar_url.clone(),
            content: c.content.clone(),
            time_ms: c.time_ms,
            liked_count: c.liked_count,
            liked: c.liked,
            location: c.location.clone(),
            reply_to: c
                .reply_to
                .as_ref()
                .map(|(name, text)| format!("@{name}: {text}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CommentsState {
    pub status: LoadStatus,
    pub total: u64,
    pub hot: Vec<CommentItem>,
    pub latest: Vec<CommentItem>,
    pub has_more: bool,
    pub loading_more: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SettingsState {
    pub quality: AudioQuality,
    /// What the current track can be played in; empty when unknown.
    pub track_qualities: Vec<AudioQuality>,
    pub autoplay: bool,
    /// Things move; off for whoever wants calm or battery.
    pub motion: bool,
    /// The crystal covers.
    pub visual_effects: bool,
    pub show_translation: bool,
    pub show_romaji: bool,
    /// Minutes until the sleep timer stops the music.
    pub sleep_minutes: Option<u32>,
    pub sleep_after_track: bool,
    pub cache_limit_mb: u64,
    /// `auto`, or the tag of a language.
    pub language: String,
    /// Songs of online lists play from a lossless file on the phone if there is one.
    pub prefer_local: bool,
    pub sound: SoundState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Loudness {
    Off,
    /// Every song equally loud.
    Track,
    /// The songs of an album keep their differences.
    Album,
}

impl From<Loudness> for ReplayGainMode {
    fn from(l: Loudness) -> Self {
        match l {
            Loudness::Off => Self::Off,
            Loudness::Track => Self::Track,
            Loudness::Album => Self::Album,
        }
    }
}

impl From<ReplayGainMode> for Loudness {
    fn from(m: ReplayGainMode) -> Self {
        match m {
            ReplayGainMode::Off => Self::Off,
            ReplayGainMode::Track => Self::Track,
            ReplayGainMode::Album => Self::Album,
        }
    }
}

/// How far the exclusive output got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ExclusiveState {
    Off,
    /// The output is being opened.
    Opening,
    Active {
        sample_rate: u32,
        bits: u8,
        /// The samples of the song arrive unchanged.
        bit_perfect: bool,
    },
    /// Shared until a USB DAC is plugged in.
    NoDac,
    /// Needs Android 14.
    OldSystem,
    /// The phone or the DAC does not take part.
    Unsupported,
}

impl ExclusiveState {
    fn of(app: &AppState) -> Self {
        if !app.settings.output_mode.is_exclusive() {
            return Self::Off;
        }
        let path = &app.status.signal_path;
        match (path.exclusive_fallback.as_deref(), path.output_sample_rate) {
            (Some(usb_dac::NO_DAC), _) => Self::NoDac,
            (Some(usb_dac::OLD_SYSTEM), _) => Self::OldSystem,
            (Some(_), _) => Self::Unsupported,
            (None, Some(sample_rate)) if path.output_mode.is_exclusive() => Self::Active {
                sample_rate,
                bits: path.output_bit_depth.unwrap_or(0),
                bit_perfect: path.bit_perfect,
            },
            _ => Self::Opening,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EqBandItem {
    pub freq_hz: f32,
    pub gain_db: f32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SoundState {
    pub speed: f32,
    pub crossfade_ms: u32,
    pub loudness: Loudness,
    pub eq_on: bool,
    /// Id of the preset; `None` once a band was moved.
    pub eq_preset: Option<String>,
    pub eq_preamp_db: f32,
    pub eq_bands: Vec<EqBandItem>,
    pub exclusive: ExclusiveState,
    /// Every output keeps its own equalizer.
    pub eq_per_device: bool,
    pub device: Option<String>,
    pub signal: SignalState,
}

/// The way of the current song from its file to the output.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct SignalState {
    pub format: Option<String>,
    pub sample_rate: Option<u32>,
    pub bits: Option<u8>,
    pub bitrate_kbps: Option<u32>,
    pub channels: Option<u16>,
    pub output_rate: Option<u32>,
    /// E.g. `f32`.
    pub output_format: Option<String>,
    pub resampled: bool,
    pub bit_perfect: bool,
    pub gain_db: Option<f32>,
    /// The file that plays instead of the online song.
    pub takeover: Option<String>,
}

impl SignalState {
    fn of(app: &AppState) -> Self {
        let takeover = app
            .current_takeover
            .as_ref()
            .map(|t| t.file_path.to_string_lossy().into_owned());
        let path = &app.status.signal_path;
        Self {
            format: path.source_format.clone(),
            sample_rate: path.source_sample_rate,
            bits: path.source_bit_depth,
            bitrate_kbps: path.source_bitrate_kbps,
            channels: path.source_channels,
            output_rate: path.output_sample_rate,
            output_format: path.output_sample_format.clone(),
            resampled: path.resampled,
            bit_perfect: path.bit_perfect,
            gain_db: path.replay_gain_db,
            takeover,
        }
    }
}

/// A song file on the phone.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FileDetails {
    pub path: String,
    pub format: String,
    pub sample_rate: Option<u32>,
    pub bits: Option<u8>,
    pub channels: Option<u8>,
    pub bitrate_kbps: Option<u32>,
    pub size: u64,
    pub track_gain_db: Option<f32>,
    pub album_gain_db: Option<f32>,
}

impl From<LocalTrackDetails> for FileDetails {
    fn from(d: LocalTrackDetails) -> Self {
        // Some readers report kilobits.
        let kbps = if d.bitrate >= 10_000 {
            d.bitrate / 1000
        } else {
            d.bitrate
        };
        Self {
            path: d.path.to_string_lossy().into_owned(),
            format: d.format,
            sample_rate: d.sample_rate,
            bits: d.bit_depth,
            channels: d.channels,
            bitrate_kbps: (kbps > 0).then_some(kbps as u32),
            size: d.file_size,
            track_gain_db: d.rg_track_gain_db,
            album_gain_db: d.rg_album_gain_db,
        }
    }
}

impl SoundState {
    fn of(app: &AppState) -> Self {
        let s = &app.settings;
        Self {
            speed: s.speed,
            crossfade_ms: s.crossfade_ms,
            loudness: s.replay_gain_mode.into(),
            eq_on: s.eq.enabled,
            eq_preset: s.eq.preset.clone(),
            eq_preamp_db: s.eq.preamp_db,
            eq_bands: s
                .eq
                .bands
                .iter()
                .map(|b| EqBandItem {
                    freq_hz: b.freq_hz,
                    gain_db: b.gain_db,
                })
                .collect(),
            exclusive: ExclusiveState::of(app),
            eq_per_device: s.auto_switch_device_eq,
            device: app.active_output_device(),
            signal: SignalState::of(app),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EqPresetItem {
    pub id: String,
    /// In the current language.
    pub name: String,
}

#[uniffi::export]
pub fn eq_presets() -> Vec<EqPresetItem> {
    mono_audio::EQ_PRESETS
        .iter()
        .map(|p| EqPresetItem {
            id: p.id.into(),
            name: AppState::eq_preset_name(p.id),
        })
        .collect()
}

/// The music files on the phone.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LocalState {
    /// The page with every local song.
    pub all: PageRoute,
    pub folders: Vec<String>,
    pub track_count: u32,
    pub scanning: bool,
}

/// Stands for Mono's own playlists where a platform is expected.
const HYBRID: &str = "mono";
/// How many results of each platform the search of all of them shows.
const SECTION_LEN: usize = 5;

/// What the app was last told.
#[derive(Default)]
pub(crate) struct Sent {
    shown: Option<PageRoute>,
    page: Option<SentPage>,
    chart: Option<(Arc<Chart>, TrackPage)>,
    home: Option<SentHome>,
    library: BTreeMap<ProviderId, Library>,
    hybrid: Option<Vec<CardItem>>,
    chapters: Vec<ChapterItem>,
    liked: BTreeMap<ProviderId, HashSet<String>>,
    charts: Option<(ProviderId, LoadStatus, Vec<ChartSummary>)>,
    search: Option<SentSearch>,
    pub suggestions_for: Option<String>,
    queue: Option<(Vec<TrackKey>, u32)>,
    lyrics: Option<(LoadStatus, Option<Arc<Lyrics>>, i64)>,
    comments: Option<(LoadStatus, CommentPage, bool)>,
    settings: Option<SettingsState>,
    local: Option<LocalState>,
}

type Library = (Vec<PlaylistSummary>, Vec<AlbumSummary>, Vec<ArtistSummary>);

impl Sent {
    pub fn is_showing(&self, route: &PageRoute) -> bool {
        self.shown.as_ref() == Some(route)
    }
}

#[derive(PartialEq)]
struct SentPage {
    route: PageRoute,
    status: LoadStatus,
    title: String,
    subtitle: String,
    /// Identity of the chart that tells how the songs moved.
    chart: Option<usize>,
    tracks: Tracks,
    collected: Option<bool>,
    albums: usize,
    loading_more: bool,
    can_load_more: bool,
}

/// Compared by identity: the core replaces the list when it changes.
struct Tracks(Arc<Vec<Track>>);

impl PartialEq for Tracks {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(PartialEq)]
struct SentSearch {
    all: bool,
    keyword: String,
    kind: SearchKind,
    sections: Vec<SentSection>,
}

#[derive(PartialEq)]
struct SentSection {
    provider: ProviderId,
    status: LoadStatus,
    count: usize,
    loading_more: bool,
    can_load_more: bool,
}

impl Session {
    pub(crate) fn open(&mut self, route: PageRoute, cx: &mut Events) {
        if self.sent.shown.as_ref() != Some(&route) {
            // The app may have dropped the page meanwhile: send it again.
            self.sent.page = None;
        }
        self.sent.shown = Some(route.clone());
        if route == PageRoute::Charts {
            let source = self.chart_source();
            self.app.select_chart_provider(source, cx);
        }
        if let PageRoute::Playlist { provider, id } = &route {
            // The playlist itself does not know how its songs moved.
            let pid = provider_of(provider);
            if self
                .app
                .chart_list(pid)
                .ready()
                .is_some_and(|l| l.iter().any(|c| c.id == *id))
            {
                self.app.load_chart_detail(pid, id.clone(), false, cx);
            }
        }
        if let PageRoute::Chart { provider, id } = &route {
            // Also what `refresh` reloads.
            let pid = provider_of(provider);
            self.app.select_chart_provider(pid, cx);
            self.app.select_chart(pid, id.clone(), cx);
        }
        if let Some(target) = route.resolve(&self.app) {
            let kind = self.app.search_kind;
            let search_again = matches!((&route, &self.sent.search),
                (PageRoute::Search { keyword }, Some(sent)) if sent.keyword == *keyword);
            if self.app.route != target {
                self.app.navigate(target, cx);
                if search_again {
                    // Coming back to the results: keep their tab.
                    self.app.set_search_kind(kind, cx);
                }
            } else if let PageRoute::Search { keyword } = &route {
                for pid in self.searched() {
                    self.app
                        .load_search_from(pid, keyword.clone(), kind, false, cx);
                }
            } else if matches!(self.app.page(&target), Load::Failed(_))
                || (route == PageRoute::Home && !self.app.home_feed().failed.is_empty())
                || (route == PageRoute::Charts
                    && matches!(self.app.chart_list(self.chart_source()), Load::Failed(_)))
            {
                self.app.refresh(cx);
            }
        }
        // `changed` is private to the runtime; navigating to the same page is silent.
        self.publish_pages();
    }

    /// The page is about to be deleted: do not open it again.
    pub(crate) fn forget(&mut self, route: &PageRoute) {
        if self.sent.is_showing(route) {
            self.sent.shown = None;
        }
    }

    /// The platform whose charts are shown.
    fn chart_source(&self) -> ProviderId {
        self.charts_of
            .filter(|id| id.enabled())
            .unwrap_or(self.app.primary())
    }

    /// The page on screen, with its route in the core.
    pub(crate) fn shown_page(&self, route: &PageRoute) -> Option<(Route, TrackPage)> {
        let target = route.resolve(&self.app)?;
        let page = match route {
            PageRoute::Chart { provider, id } => {
                chart_page(self.app.chart_detail(provider_of(provider), id).ready()?)
            }
            _ => self.app.page(&target).ready()?.clone(),
        };
        Some((target, page))
    }

    /// Like [`AppState::page`], for charts too. An unchanged chart keeps its
    /// list, which is compared by identity.
    fn load_of(&mut self, shown: &PageRoute, route: &Route) -> Load<TrackPage> {
        let PageRoute::Chart { provider, id } = shown else {
            return self.app.page(route);
        };
        match self.app.chart_detail(provider_of(provider), id) {
            Load::Ready(chart) => {
                if let Some((known, page)) = &self.sent.chart
                    && Arc::ptr_eq(known, &chart)
                {
                    return Load::Ready(page.clone());
                }
                let page = chart_page(&chart);
                self.sent.chart = Some((chart, page.clone()));
                Load::Ready(page)
            }
            Load::Failed(e) => Load::Failed(e),
            Load::Loading => Load::Loading,
            Load::Idle => Load::Idle,
        }
    }

    pub(crate) fn publish_pages(&mut self) {
        self.publish_page();
        self.publish_home();
        self.publish_library();
        self.publish_charts();
        self.publish_search();
        self.publish_queue();
        self.publish_lyrics();
        self.publish_chapters();
        self.publish_comments();
        self.publish_settings();
        self.publish_local();
    }

    fn publish_page(&mut self) {
        let Some(shown) = self.sent.shown.clone().filter(PageRoute::has_tracks) else {
            return;
        };
        let Some(route) = shown.resolve(&self.app) else {
            return;
        };
        if self.app.route != route {
            // The liked list became known after it was opened.
            self.app.navigate(route.clone(), &mut Events::default());
        }
        if shown == PageRoute::Recent
            && let Some(sent) = &self.sent.page
            && sent.route == shown
            && *sent.tracks.0 == self.app.recent
        {
            return;
        }
        let load = self.load_of(&shown, &route);
        let mut status = LoadStatus::of(&load);
        let old = self.sent.page.as_ref().filter(|p| p.route == shown);
        let pid = shown.provider().unwrap_or(self.app.primary());
        self.verify_url(pid, &mut status, old.map(|p| &p.status));
        let page = load.ready();
        let account = self.app.account(pid);
        let signed_in = account.is_some_and(|a| a.user.is_some());
        let hybrid = matches!(route, Route::HybridPlaylist(_));
        let owned = hybrid
            || matches!(&route, Route::Playlist(_, id) if account.is_some_and(|a| a.owns_playlist(id)));
        let editable = hybrid
            || matches!(&route, Route::Playlist(ProviderId::LOCAL, id) if AppState::is_custom_local_playlist(id));
        let chart = match &route {
            Route::Playlist(pid, id) => self.app.chart_detail(*pid, id).ready().cloned(),
            _ => match &shown {
                PageRoute::Chart { provider, id } => self
                    .app
                    .chart_detail(provider_of(provider), id)
                    .ready()
                    .cloned(),
                _ => None,
            },
        };
        let collected = account
            // Everything local is in the library anyway.
            .filter(|_| signed_in && !owned && pid != ProviderId::LOCAL)
            .and_then(|a| match &route {
                Route::Playlist(_, id) => Some(a.has_playlist(id)),
                Route::Album(_, id) => Some(a.has_album(id)),
                Route::Artist(_, id) => Some(a.follows(id)),
                _ => None,
            });
        let albums = match &route {
            Route::Artist(pid, id) => self.app.artist_albums(*pid, id),
            _ => Load::Idle,
        };
        let (loading_more, can_load_more) = match &route {
            Route::Artist(pid, id) => (
                self.app.is_loading_more_artist(*pid, id),
                self.app.can_load_more_artist(*pid, id),
            ),
            _ => (false, false),
        };
        let sent = SentPage {
            route: shown.clone(),
            status: status.clone(),
            title: page.map(|p| p.title.display()).unwrap_or_default(),
            subtitle: page.map(|p| p.subtitle.display()).unwrap_or_default(),
            chart: chart.as_ref().map(|c| Arc::as_ptr(c) as usize),
            tracks: Tracks(match page {
                // Built anew each time: keep the list while it has the same songs.
                Some(p) if hybrid && old.is_some_and(|o| *o.tracks.0 == *p.tracks) => {
                    old.map(|o| o.tracks.0.clone()).unwrap_or_default()
                }
                Some(p) => p.tracks.clone(),
                // One shared empty list, so that a waiting page stays equal.
                None => old.map(|p| p.tracks.0.clone()).unwrap_or_default(),
            }),
            collected,
            albums: albums.ready().map_or(0, Vec::len),
            loading_more,
            can_load_more,
        };
        if self.sent.page.as_ref() == Some(&sent) {
            return;
        }
        self.listener.on_page(PageState {
            route: shown,
            status,
            title: sent.title.clone(),
            subtitle: sent.subtitle.clone(),
            cover_url: page.and_then(|p| p.cover_url.clone()),
            tracks: page.map(|p| track_items(&p.tracks)).unwrap_or_default(),
            collected,
            owned,
            editable,
            notes: page
                .map(|p| self.notes(&p.tracks, chart.as_deref()))
                .unwrap_or_default(),
            albums: albums.ready().map(|a| cards(pid, a)).unwrap_or_default(),
            loading_more,
            can_load_more,
        });
        self.sent.page = Some(sent);
    }

    fn notes(&self, tracks: &[Track], chart: Option<&Chart>) -> Vec<TrackNote> {
        let trends: HashMap<&TrackKey, TrendItem> = chart
            .iter()
            .flat_map(|c| &c.entries)
            .filter_map(|e| Some((&e.track.key, e.trend?.into())))
            .collect();
        tracks
            .iter()
            .enumerate()
            .filter_map(|(index, t)| {
                let note = TrackNote {
                    index: index as u32,
                    progress: self.app.track_progress_pct(&t.key),
                    trend: trends.get(&t.key).copied(),
                };
                (note.progress.is_some() || note.trend.is_some()).then_some(note)
            })
            .collect()
    }

    fn publish_home(&mut self) {
        let feed = self.app.home_feed();
        let old = self.sent.home.as_ref();
        let daily: Vec<(ProviderId, Tracks)> = feed
            .platforms
            .iter()
            .filter(|pid| self.app.provider_caps(**pid).has(Capability::Daily))
            .map(|&pid| {
                let tracks = match self.app.page(&Route::Daily(pid)) {
                    Load::Ready(page) => page.tracks,
                    // Keep the same empty list, so that waiting for it stays equal.
                    _ => old
                        .and_then(|h| h.daily.iter().find(|(p, _)| *p == pid))
                        .map_or_else(Default::default, |(_, t)| t.0.clone()),
                };
                (pid, Tracks(tracks))
            })
            .collect();
        if old.is_some_and(|h| {
            h.platforms == feed.platforms
                && h.loading == feed.loading
                && h.daily == daily
                && h.items == feed.items
                && h.loading_more == feed.loading_more
                && h.can_load_more == feed.can_load_more
                && h.failed == feed.failed
        }) {
            return;
        }
        let failures: Vec<HomeFailure> = feed
            .failed
            .iter()
            .map(|(pid, error)| {
                let mut status = LoadStatus::of(&Load::<()>::Failed(error.clone()));
                let shown = old.and_then(|h| h.failures.iter().find(|f| f.provider == pid.key()));
                self.verify_url(*pid, &mut status, shown.map(|f| &f.status));
                HomeFailure {
                    provider: pid.key().into(),
                    status,
                }
            })
            .collect();
        self.listener.on_home(HomeState {
            platforms: feed.platforms.iter().map(|p| p.key().into()).collect(),
            loading: feed.loading,
            daily: daily
                .iter()
                .map(|(pid, tracks)| HomeDaily {
                    provider: pid.key().into(),
                    tracks: track_items(&tracks.0),
                })
                .collect(),
            items: feed
                .items
                .iter()
                .map(|item| {
                    let pid = item.provider();
                    let (card, track) = match item {
                        HomeItem::Playlist(_, p) => (Some(CardItem::from((pid, p))), None),
                        HomeItem::Track(t) => (None, Some(TrackItem::from(t))),
                    };
                    HomeEntry {
                        provider: pid.key().into(),
                        card,
                        track,
                    }
                })
                .collect(),
            loading_more: feed.loading_more,
            can_load_more: feed.can_load_more,
            failed: failures.clone(),
        });
        self.sent.home = Some(SentHome {
            platforms: feed.platforms,
            loading: feed.loading,
            daily,
            items: feed.items,
            loading_more: feed.loading_more,
            can_load_more: feed.can_load_more,
            failed: feed.failed,
            failures,
        });
    }

    fn publish_library(&mut self) {
        let hybrid: Vec<CardItem> = self
            .app
            .hybrid_playlists
            .iter()
            .map(CardItem::from)
            .collect();
        if self.sent.hybrid.as_ref() != Some(&hybrid) {
            self.listener.on_library(LibraryState {
                provider: HYBRID.into(),
                created: hybrid.clone(),
                ..Default::default()
            });
            self.sent.hybrid = Some(hybrid);
        }
        let mut likes_changed = false;
        // Platforms whose plugin was switched off or deleted.
        let gone: Vec<ProviderId> = self
            .sent
            .library
            .keys()
            .copied()
            .filter(|pid| self.app.account(*pid).is_none())
            .collect();
        for pid in gone {
            self.sent.library.remove(&pid);
            likes_changed |= self.sent.liked.remove(&pid).is_some();
            self.listener.on_library(LibraryState {
                provider: pid.key().into(),
                ..Default::default()
            });
        }
        for pid in ProviderId::all_enabled() {
            let Some(account) = self.app.account(pid) else {
                continue;
            };
            if self.sent.liked.get(&pid) != Some(&account.liked) {
                self.sent.liked.insert(pid, account.liked.clone());
                likes_changed = true;
            }
            if self.sent.library.get(&pid).is_some_and(|(p, al, ar)| {
                *p == account.playlists
                    && *al == account.saved_albums
                    && *ar == account.followed_artists
            }) {
                continue;
            }
            let (created, collected) = account.split_playlists();
            self.listener.on_library(LibraryState {
                provider: pid.key().into(),
                liked: account.liked_playlist().map(|p| CardItem {
                    route: PageRoute::Liked {
                        provider: pid.key().into(),
                    },
                    ..CardItem::from((pid, p))
                }),
                created: cards(pid, created),
                collected: cards(pid, collected),
                albums: cards(pid, &account.saved_albums),
                artists: cards(pid, &account.followed_artists),
            });
            self.sent.library.insert(
                pid,
                (
                    account.playlists.clone(),
                    account.saved_albums.clone(),
                    account.followed_artists.clone(),
                ),
            );
        }
        if likes_changed {
            self.listener.on_liked(
                self.sent
                    .liked
                    .iter()
                    .flat_map(|(pid, keys)| keys.iter().map(|k| format!("{}:{k}", pid.key())))
                    .collect(),
            );
        }
    }

    fn publish_charts(&mut self) {
        if self.sent.shown != Some(PageRoute::Charts) {
            return;
        }
        let pid = self.chart_source();
        let load = self.app.chart_list(pid);
        let status = LoadStatus::of(&load);
        let list = load.ready().cloned().unwrap_or_default();
        let now = (pid, status, list);
        if self.sent.charts.as_ref() == Some(&now) {
            return;
        }
        self.listener.on_charts(ChartsState {
            provider: pid.key().into(),
            platforms: self
                .app
                .chart_platforms()
                .into_iter()
                .map(|p| p.key().into())
                .collect(),
            status: now.1.clone(),
            charts: cards(pid, &now.2),
        });
        self.sent.charts = Some(now);
    }

    /// The platforms of the app and who is signed in to them.
    pub(crate) fn accounts(&self) -> Vec<AccountItem> {
        online::platforms()
            .into_iter()
            .map(|pid| {
                let caps = self.app.provider_caps(pid);
                let offers = |method| caps.login_methods.contains(&method);
                let platform = pid.platform();
                AccountItem {
                    provider: pid.key().into(),
                    name: pid.name().into_owned(),
                    user: UserItem::of(&self.app, pid),
                    profiles: self
                        .app
                        .profiles(pid)
                        .into_iter()
                        .map(|(user, active)| ProfileItem {
                            id: user.id.clone(),
                            nickname: user.nickname.clone(),
                            avatar_url: user.avatar_url.clone(),
                            active,
                        })
                        .collect(),
                    expired: self.app.account(pid).is_some_and(|a| a.expired),
                    has_daily: caps.has(Capability::Daily),
                    has_radio: caps.has(Capability::Radio),
                    has_saved_albums: caps.has(Capability::SavedAlbums),
                    login: LoginOptions {
                        sms: offers(LoginMethod::SmsCode),
                        password: offers(LoginMethod::Password),
                        qr: offers(LoginMethod::Qr(QrVariant::App)),
                    },
                    icon: platform.map(|p| p.icon.clone()).unwrap_or_default(),
                    track_url: platform.and_then(|p| p.track_url.clone()),
                    app: platform.and_then(|p| p.android_app.clone()),
                }
            })
            .collect()
    }

    fn publish_search(&mut self) {
        if let Some(keyword) = &self.sent.suggestions_for
            && let Load::Ready(list) = self.app.suggestions(keyword)
        {
            self.listener.on_suggestions(keyword.clone(), list);
            self.sent.suggestions_for = None;
        }
        let Route::Search(keyword) = self.app.route.clone() else {
            return;
        };
        let kind = self.app.search_kind;
        let all = self.app.searching_all();
        let pages: Vec<_> = self
            .searched()
            .into_iter()
            .map(|pid| (pid, self.app.search_result_for(pid, &keyword, kind)))
            .collect();
        let old = self
            .sent
            .search
            .as_ref()
            .filter(|s| s.keyword == keyword && s.kind == kind);
        let sections = pages
            .iter()
            .map(|(pid, page)| {
                let pid = *pid;
                let mut status = LoadStatus::of(page);
                let shown = old.and_then(|s| s.sections.iter().find(|s| s.provider == pid));
                self.verify_url(pid, &mut status, shown.map(|s| &s.status));
                SentSection {
                    provider: pid,
                    status,
                    count: page.ready().map_or(0, |p| p.len()),
                    loading_more: self.app.is_loading_more_search(pid, &keyword, kind),
                    can_load_more: self.app.can_load_more_search(pid, &keyword, kind),
                }
            })
            .collect();
        let sent = SentSearch {
            all,
            keyword,
            kind,
            sections,
        };
        if self.sent.search.as_ref() == Some(&sent) {
            return;
        }
        let limit = if all { SECTION_LEN } else { usize::MAX };
        let sections = pages
            .iter()
            .zip(&sent.sections)
            .map(|((pid, page), sent)| {
                let pid = *pid;
                let (mut tracks, mut found) = (Vec::new(), Vec::new());
                match page.ready().map(|p| &p.results) {
                    Some(SearchResults::Tracks(v)) => {
                        tracks = v.iter().take(limit).map(TrackItem::from).collect();
                    }
                    Some(SearchResults::Playlists(v)) => found = cards(pid, v.iter().take(limit)),
                    Some(SearchResults::Albums(v)) => found = cards(pid, v.iter().take(limit)),
                    Some(SearchResults::Artists(v)) => found = cards(pid, v.iter().take(limit)),
                    None => {}
                }
                SearchSection {
                    provider: pid.key().into(),
                    name: pid.name().into_owned(),
                    status: sent.status.clone(),
                    tracks,
                    cards: found,
                    loading_more: sent.loading_more,
                    // More than what is shown, here or on the next page.
                    can_load_more: sent.can_load_more || sent.count > limit,
                }
            })
            .collect();
        self.listener.on_search(SearchState {
            source: (!all).then(|| self.app.search_provider.key().into()),
            keyword: sent.keyword.clone(),
            tab: kind.into(),
            sections,
        });
        self.sent.search = Some(sent);
    }

    /// The platforms whose results are on the search page.
    pub(crate) fn searched(&self) -> Vec<ProviderId> {
        if self.app.searching_all() {
            self.app.search_platforms()
        } else {
            vec![self.app.search_provider]
        }
    }

    /// The verification page is handed out once: keep it while the same
    /// failure is on screen.
    fn verify_url(&self, pid: ProviderId, status: &mut LoadStatus, shown: Option<&LoadStatus>) {
        if let LoadStatus::Failed { verify_url, .. } = status {
            *verify_url = self
                .app
                .provider(pid)
                .and_then(|p| p.take_verification_url())
                .or_else(|| match shown {
                    Some(LoadStatus::Failed { verify_url, .. }) => verify_url.clone(),
                    _ => None,
                });
        }
    }

    fn publish_queue(&mut self) {
        let tracks = self.app.queue.tracks();
        let index = self.app.queue.current_index().unwrap_or(0) as u32;
        if self.sent.queue.as_ref().is_some_and(|(keys, i)| {
            *i == index
                && keys.len() == tracks.len()
                && keys.iter().eq(tracks.iter().map(|t| &t.key))
        }) {
            return;
        }
        self.listener.on_queue(track_items(tracks), index);
        self.sent.queue = Some((tracks.iter().map(|t| t.key.clone()).collect(), index));
    }

    fn publish_lyrics(&mut self) {
        let status = LoadStatus::of(&self.app.lyrics);
        let lyrics = self.app.lyrics.ready().cloned();
        let offset = self.app.lyric_offset_ms;
        if let Some((s, l, o)) = &self.sent.lyrics
            && *s == status
            && *o == offset
            && l.as_ref().map(Arc::as_ptr) == lyrics.as_ref().map(Arc::as_ptr)
        {
            return;
        }
        let prepared = lyrics
            .as_deref()
            .filter(|l| has_lyric_content(l.lines.iter().map(|line| line.text.as_str())))
            .map(|l| Arc::new(PreparedLyrics::from_core(l)));
        let lines = prepared
            .iter()
            .flat_map(|l| &l.lines)
            .map(LyricLineItem::from)
            .collect();
        *crate::lyrics::CURRENT.lock().unwrap() = prepared.map(|lyrics| {
            let key = self.app.current_track().map(|t| &t.key);
            let track = key.map_or_else(String::new, |k| format!("{}:{}", k.provider.key(), k.id));
            (track, lyrics)
        });
        self.listener.on_lyrics(LyricsState {
            status: status.clone(),
            lines,
            offset_ms: offset,
        });
        self.sent.lyrics = Some((status, lyrics, offset));
    }

    fn publish_chapters(&mut self) {
        let now: Vec<ChapterItem> = self
            .app
            .chapters
            .iter()
            .map(|c| ChapterItem {
                start_ms: c.start_ms,
                title: c.title.clone(),
            })
            .collect();
        if self.sent.chapters != now {
            self.listener.on_chapters(now.clone());
            self.sent.chapters = now;
        }
    }

    fn publish_comments(&mut self) {
        let status = LoadStatus::of(&self.app.comments);
        let empty = CommentPage::default();
        let page = self.app.comments.ready().unwrap_or(&empty);
        let more = self.app.comments_loading_more;
        if self
            .sent
            .comments
            .as_ref()
            .is_some_and(|(s, p, m)| *s == status && *m == more && p == page)
        {
            return;
        }
        self.listener.on_comments(CommentsState {
            status: status.clone(),
            total: page.total,
            hot: page.hot.iter().map(CommentItem::from).collect(),
            latest: page.comments.iter().map(CommentItem::from).collect(),
            has_more: page.has_more,
            loading_more: more,
        });
        self.sent.comments = Some((status, page.clone(), more));
    }

    fn publish_local(&mut self) {
        let now = LocalState {
            all: PageRoute::Playlist {
                provider: ProviderId::LOCAL.key().into(),
                id: LOCAL_ALL_ID.into(),
            },
            folders: self
                .app
                .local_folders
                .iter()
                .map(|f| f.to_string_lossy().into_owned())
                .collect(),
            track_count: self.app.local_track_count as u32,
            scanning: self.app.local_scanning,
        };
        if self.sent.local.as_ref() != Some(&now) {
            self.listener.on_local(now.clone());
            self.sent.local = Some(now);
        }
    }

    pub(crate) fn publish_settings(&mut self) {
        let app = &self.app;
        let now = SettingsState {
            quality: app.settings.quality.into(),
            track_qualities: app
                .track_qualities
                .iter()
                .flatten()
                .map(|q| (*q).into())
                .collect(),
            autoplay: app.settings.autoplay,
            motion: !app.settings.theme.reduce_motion,
            visual_effects: app.settings.theme.advanced_visual_effects,
            show_translation: app.settings.show_lyric_translation,
            show_romaji: app.settings.show_lyric_romaji,
            sleep_minutes: app
                .sleep_remaining()
                .map(|left| left.as_secs().div_ceil(60) as u32),
            sleep_after_track: app.sleep == SleepTimer::AfterTrack,
            cache_limit_mb: app.settings.audio_cache_mb,
            language: app.settings.language.key().into(),
            prefer_local: app.settings.prefer_local_lossless,
            sound: SoundState::of(app),
        };
        if self.sent.settings.as_ref() == Some(&now) {
            return;
        }
        self.listener.on_settings(now.clone());
        self.sent.settings = Some(now);
    }
}

pub(crate) fn provider_of(key: &str) -> ProviderId {
    ProviderId::from_key(key)
        .filter(|id| id.enabled() || id.platform().is_some())
        .unwrap_or_else(online::default_platform)
}
