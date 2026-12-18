use std::borrow::Cow;

use rust_i18n::t;
use serde::{Deserialize, Serialize};

/// Identifies which music platform an item came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ProviderId {
    NetEase,
    QqMusic,
    YouTubeMusic,
    Spotify,
    AppleMusic,
    Bilibili,
    Local,
}

impl ProviderId {
    /// Sources enabled in this build. Keep ALL for persisted IDs and metadata.
    pub const ENABLED: [Self; 3] = [Self::NetEase, Self::Bilibili, Self::Local];

    pub fn enabled(self) -> bool {
        Self::ENABLED.contains(&self)
    }

    pub fn from_enabled_key(key: &str) -> Option<Self> {
        Self::from_key(key).filter(|id| id.enabled())
    }

    /// Every platform Mono plans to support, in display order.
    pub const ALL: [ProviderId; 7] = [
        ProviderId::NetEase,
        ProviderId::QqMusic,
        ProviderId::YouTubeMusic,
        ProviderId::Spotify,
        ProviderId::AppleMusic,
        ProviderId::Bilibili,
        ProviderId::Local,
    ];

    /// Stable machine key, used for file names and dev routes.
    pub fn key(self) -> &'static str {
        match self {
            ProviderId::NetEase => "netease",
            ProviderId::QqMusic => "qqmusic",
            ProviderId::YouTubeMusic => "ytmusic",
            ProviderId::Spotify => "spotify",
            ProviderId::AppleMusic => "applemusic",
            ProviderId::Bilibili => "bilibili",
            ProviderId::Local => "local",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    pub fn name(self) -> Cow<'static, str> {
        match self {
            ProviderId::NetEase => t!("provider.netease.name"),
            ProviderId::QqMusic => t!("provider.qqmusic.name"),
            ProviderId::YouTubeMusic => t!("provider.ytmusic.name"),
            ProviderId::Spotify => t!("provider.spotify.name"),
            ProviderId::AppleMusic => t!("provider.applemusic.name"),
            ProviderId::Bilibili => t!("provider.bilibili.name"),
            ProviderId::Local => t!("provider.local.name"),
        }
    }

    pub fn description(self) -> Cow<'static, str> {
        match self {
            ProviderId::NetEase => t!("provider.netease.description"),
            ProviderId::QqMusic => t!("provider.qqmusic.description"),
            ProviderId::YouTubeMusic => t!("provider.ytmusic.description"),
            ProviderId::Spotify => t!("provider.spotify.description"),
            ProviderId::AppleMusic => t!("provider.applemusic.description"),
            ProviderId::Bilibili => t!("provider.bilibili.description"),
            ProviderId::Local => t!("provider.local.description"),
        }
    }

    /// Audio is played by the platform's own official player (DRM), so Mono
    /// has no say in the quality.
    pub fn official_player(self) -> bool {
        false
    }

    /// Brand-ish accent used for badges, as `0xRRGGBB`.
    pub fn color(self) -> u32 {
        match self {
            ProviderId::NetEase => 0xe60026,
            ProviderId::QqMusic => 0x31c27c,
            ProviderId::YouTubeMusic => 0xff0000,
            ProviderId::Spotify => 0x1db954,
            ProviderId::AppleMusic => 0xfa2d48,
            ProviderId::Bilibili => 0x00a1d6,
            ProviderId::Local => 0x6b7280,
        }
    }
}

/// Globally unique track identity across providers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TrackKey {
    pub provider: ProviderId,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Album {
    pub id: String,
    pub name: String,
    pub cover_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub key: TrackKey,
    pub name: String,
    /// Subtitle / alias, e.g. "动画《记忆管理局》主题曲".
    pub alias: Option<String>,
    pub artists: Vec<Artist>,
    pub album: Album,
    pub duration_ms: u64,
    /// Requires a paid membership to play in full.
    pub vip: bool,
}

impl Track {
    pub fn id(&self) -> &str {
        &self.key.id
    }

    pub fn artist_names(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: String,
    pub nickname: String,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistSummary {
    pub id: String,
    pub name: String,
    pub cover_url: Option<String>,
    pub play_count: u64,
    pub track_count: u64,
    pub creator: Option<UserProfile>,
    /// The user's "liked songs" playlist.
    pub is_liked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlist {
    pub summary: PlaylistSummary,
    pub description: Option<String>,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumSummary {
    pub id: String,
    pub name: String,
    pub cover_url: Option<String>,
    pub artist_name: String,
    pub track_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistSummary {
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
    pub album_count: u64,
    pub description: Option<String>,
}

/// What a search looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SearchKind {
    #[default]
    Tracks,
    Playlists,
    Albums,
    Artists,
}

impl SearchKind {
    pub const ALL: [SearchKind; 4] = [
        SearchKind::Tracks,
        SearchKind::Playlists,
        SearchKind::Albums,
        SearchKind::Artists,
    ];

    pub fn label(self) -> Cow<'static, str> {
        match self {
            SearchKind::Tracks => t!("search_kind.tracks"),
            SearchKind::Playlists => t!("search_kind.playlists"),
            SearchKind::Albums => t!("search_kind.albums"),
            SearchKind::Artists => t!("search_kind.artists"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchResults {
    Tracks(Vec<Track>),
    Playlists(Vec<PlaylistSummary>),
    Albums(Vec<AlbumSummary>),
    Artists(Vec<ArtistSummary>),
}

impl SearchResults {
    /// No results of `kind`.
    pub fn empty(kind: SearchKind) -> Self {
        match kind {
            SearchKind::Tracks => Self::Tracks(Vec::new()),
            SearchKind::Playlists => Self::Playlists(Vec::new()),
            SearchKind::Albums => Self::Albums(Vec::new()),
            SearchKind::Artists => Self::Artists(Vec::new()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPage {
    /// Total matches on the server (may exceed what was returned).
    pub total: u64,
    pub results: SearchResults,
}

impl SearchPage {
    pub fn len(&self) -> usize {
        match &self.results {
            SearchResults::Tracks(v) => v.len(),
            SearchResults::Playlists(v) => v.len(),
            SearchResults::Albums(v) => v.len(),
            SearchResults::Artists(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub user: UserProfile,
    pub content: String,
    /// Unix time in milliseconds.
    pub time_ms: u64,
    pub liked_count: u64,
    pub liked: bool,
    /// IP location shown by the platform, e.g. "上海".
    pub location: Option<String>,
    /// The comment this one replies to: (nickname, content).
    pub reply_to: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommentPage {
    pub total: u64,
    /// Highlighted ("精彩") comments; only on the first page.
    pub hot: Vec<Comment>,
    pub comments: Vec<Comment>,
    pub has_more: bool,
}

/// Compact count as NetEase shows it: `999+`, `1w+`, `10w+`, `100w+`.
pub fn format_compact(n: u64) -> String {
    format_compact_for(n, rust_i18n::locale().starts_with("zh"))
}

fn format_compact_for(n: u64, chinese: bool) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => "999+".into(),
        10_000..=99_999 if chinese => format!("{}w+", n / 10_000),
        10_000..=99_999 => format!("{}K+", n / 1_000),
        100_000..=999_999 if chinese => "10w+".into(),
        100_000..=999_999 => format!("{}K+", n / 1_000),
        _ if chinese => "100w+".into(),
        _ => format!("{}K+", n / 1_000),
    }
}

/// Server-driven home page building blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HomeSection {
    /// Personal daily recommendation entry.
    DailyHero { title: String, subtitle: String },
    /// A grid / row of playlist cards.
    PlaylistGrid {
        title: String,
        items: Vec<PlaylistSummary>,
    },
    /// A grid / row of directly playable track cards (e.g. Bilibili recommendations).
    TrackGrid { title: String, items: Vec<Track> },
}

/// A titled section of a track, e.g. a Bilibili video's 分段章节.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chapter {
    pub start_ms: u64,
    /// 0 when the platform doesn't say (the next chapter's start applies).
    pub end_ms: u64,
    pub title: String,
}

/// Summary of an official music chart / ranking (e.g. 热歌榜, 飙升榜, Top 50).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartSummary {
    pub id: String,
    pub name: String,
    pub cover_url: Option<String>,
    /// Update cadence or note from the platform, e.g. "每天更新", "每周更新".
    #[serde(default)]
    pub update_hint: Option<String>,
    #[serde(default)]
    pub play_count: u64,
}

/// Rank movement or popularity surge indicator for a chart entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RankTrend {
    /// Climbed by `n` positions.
    Up(u32),
    /// Dropped by `n` positions.
    Down(u32),
    /// Unchanged position.
    Same,
    /// Newly entered the chart.
    New,
    /// Surge percentage (e.g. 飙升榜 `+293%`).
    Surge(u32),
}

/// One ranked track on a chart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartEntry {
    /// 1-based position on the chart.
    pub rank: u32,
    #[serde(default)]
    pub trend: Option<RankTrend>,
    pub track: Track,
}

/// Full contents of a platform's music chart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chart {
    pub summary: ChartSummary,
    #[serde(default)]
    pub description: Option<String>,
    pub entries: Vec<ChartEntry>,
}

/// Requested audio quality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Quality {
    Standard,
    #[default]
    Higher,
    Lossless,
    HiRes,
}

impl Quality {
    pub fn label(self) -> Cow<'static, str> {
        match self {
            Quality::Standard => t!("quality.standard"),
            Quality::Higher => t!("quality.higher"),
            Quality::Lossless => t!("quality.lossless"),
            Quality::HiRes => t!("quality.hires"),
        }
    }

    pub const ALL: [Quality; 4] = [
        Quality::Standard,
        Quality::Higher,
        Quality::Lossless,
        Quality::HiRes,
    ];

    /// Every quality up to and including `max`.
    pub fn up_to(max: Quality) -> Vec<Quality> {
        let n = Self::ALL
            .iter()
            .position(|q| *q == max)
            .map_or(0, |i| i + 1);
        Self::ALL[..n].to_vec()
    }

    pub fn rank(self) -> u8 {
        match self {
            Quality::Standard => 0,
            Quality::Higher => 1,
            Quality::Lossless => 2,
            Quality::HiRes => 3,
        }
    }

    pub fn is_lossless(self) -> bool {
        matches!(self, Quality::Lossless | Quality::HiRes)
    }
}

/// ReplayGain loudness normalization mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayGainMode {
    Off,
    #[default]
    Track,
    Album,
}

impl ReplayGainMode {
    pub const ALL: [ReplayGainMode; 3] = [
        ReplayGainMode::Off,
        ReplayGainMode::Track,
        ReplayGainMode::Album,
    ];
}

/// Which playback engine plays a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum BackendKind {
    /// Mono's own rodio/symphonia engine (NetEase, QQ Music, Bilibili, local files).
    #[default]
    Engine,
    /// Spotify's official embed player in a WebView (DRM-protected audio).
    Spotify,
    /// Apple MusicKit (DRM-protected audio).
    MusicKit,
}

impl BackendKind {
    pub fn name(self) -> Cow<'static, str> {
        match self {
            BackendKind::Engine => Cow::Borrowed("Mono"),
            BackendKind::Spotify => Cow::Borrowed("Spotify"),
            BackendKind::MusicKit => Cow::Borrowed("Apple Music"),
        }
    }
}

/// How a provider wants a track played.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackRoute {
    /// A fetchable audio stream (HTTP URL or local file) for Mono's engine.
    Stream(StreamSource),
    /// The audio is DRM-protected; an official SDK / WebView must play it.
    Delegated(DelegatedPlayback),
}

impl PlaybackRoute {
    pub fn backend(&self) -> BackendKind {
        match self {
            PlaybackRoute::Stream(_) => BackendKind::Engine,
            PlaybackRoute::Delegated(d) => d.backend,
        }
    }
}

/// Transparent on-the-fly stream decryption performed by `mono-audio`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamDecrypt {
    /// AES-128-CTR with a 128-bit big-endian counter (Spotify CDN Ogg/MP3).
    Aes128Ctr { key: [u8; 16], iv: [u8; 16] },
}

/// A resolved, directly fetchable audio stream (HTTP URL or local file path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StreamSource {
    pub url: String,
    /// HTTP headers required to fetch `url` (e.g. Bilibili's `Referer`).
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// When `url` stops working, as unix milliseconds (`None`: never / unknown).
    #[serde(default)]
    pub expires_at: Option<u64>,
    pub bitrate: u64,
    pub size: u64,
    pub format: String,
    /// Only a preview clip is available (e.g. VIP track without membership).
    pub trial: bool,
    /// Quality actually delivered (may be lower than requested).
    pub quality: Option<Quality>,
    /// Segment start offset in milliseconds (e.g. CUE sheet track).
    #[serde(default)]
    pub range_start_ms: Option<u64>,
    /// Segment end offset in milliseconds (e.g. CUE sheet track).
    #[serde(default)]
    pub range_end_ms: Option<u64>,
    /// Track duration reported by the stream endpoint when metadata lacked it.
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// Loudness normalization: the gain that brings this track to Mono's
    /// reference loudness, in hundredths of a dB (see [`replay_gain_mb`]).
    #[serde(default)]
    pub gain_mb: Option<i32>,
    /// Optional album-level ReplayGain value in hundredths of a dB.
    #[serde(default)]
    pub album_gain_mb: Option<i32>,
    /// Native sample rate in Hz when already known (e.g. local tracks).
    #[serde(default)]
    pub sample_rate: Option<u32>,
    /// Native bit depth when already known (e.g. 16 / 24 / 32 for lossless).
    #[serde(default)]
    pub bit_depth: Option<u8>,
    /// Channel count when already known.
    #[serde(default)]
    pub channels: Option<u8>,
    /// Optional on-the-fly decryption applied by `mono-audio` while reading/seeking.
    #[serde(default)]
    pub decrypt: Option<StreamDecrypt>,
    /// Byte offset where the actual audio container starts (e.g. Spotify's
    /// 167-byte Ogg metadata header `0xa7`).
    #[serde(default)]
    pub body_offset: u64,
}

/// Select the effective gain in hundredths of a dB for the active [`ReplayGainMode`].
pub fn select_replay_gain_mb(
    mode: ReplayGainMode,
    track_gain_mb: Option<i32>,
    album_gain_mb: Option<i32>,
) -> Option<i32> {
    match mode {
        ReplayGainMode::Off => None,
        ReplayGainMode::Track => track_gain_mb.or(album_gain_mb),
        ReplayGainMode::Album => album_gain_mb.or(track_gain_mb),
    }
}

/// Mono's reference loudness is about -14 LUFS (what streaming services
/// normalize to). ReplayGain values (NetEase, QQ Music, file tags) target
/// about -18 LUFS, so they are raised by this much.
const REPLAY_GAIN_TO_REFERENCE_DB: f32 = 4.0;

/// [`StreamSource::gain_mb`] from a ReplayGain-style track gain (dB) and
/// optional sample peak (1.0 = full scale), limited so the peak won't clip.
pub fn replay_gain_mb(gain_db: f32, peak: Option<f32>) -> Option<i32> {
    gain_to_mb(gain_db + REPLAY_GAIN_TO_REFERENCE_DB, peak)
}

/// [`StreamSource::gain_mb`] from how many dB a track is louder than the
/// -14 LUFS reference (YouTube's `loudnessDb`).
pub fn loudness_db_gain_mb(loudness_db: f32) -> Option<i32> {
    gain_to_mb(-loudness_db, None)
}

fn gain_to_mb(gain_db: f32, peak: Option<f32>) -> Option<i32> {
    if !gain_db.is_finite() {
        return None;
    }
    let mut g = gain_db;
    if let Some(p) = peak.filter(|p| p.is_finite() && *p > 0.0) {
        g = g.min(-20.0 * p.log10());
    }
    Some((g.clamp(-20.0, 10.0) * 100.0).round() as i32)
}

/// Linear amplitude factor for [`StreamSource::gain_mb`].
pub fn gain_factor(gain_mb: Option<i32>) -> f32 {
    gain_mb.map_or(1.0, |mb| 10f32.powf(mb as f32 / 2000.0))
}

impl StreamSource {
    /// Whether `url` expires within `margin_ms` from now.
    pub fn expires_within(&self, margin_ms: u64) -> bool {
        self.expires_at
            .is_some_and(|at| now_ms().saturating_add(margin_ms) >= at)
    }
}

/// A track handed to an official SDK, identified by the platform's URI
/// (e.g. `spotify:track:...`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedPlayback {
    pub backend: BackendKind,
    pub uri: String,
}

/// Current unix time in milliseconds.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Human-friendly play count, e.g. `3280万`, `27.4亿`.
pub fn format_count(n: u64) -> String {
    if n >= 100_000_000 {
        format!("{:.1}亿", n as f64 / 100_000_000.0)
    } else if n >= 100_000 {
        format!("{}万", n / 10_000)
    } else {
        n.to_string()
    }
}

/// `mm:ss`
pub fn format_duration(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts() {
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(32_800_000), "3280万");
        assert_eq!(format_count(2_740_000_000), "27.4亿");
    }

    #[test]
    fn compact() {
        assert_eq!(format_compact_for(12, true), "12");
        assert_eq!(format_compact_for(5_000, true), "999+");
        assert_eq!(format_compact_for(19_430, true), "1w+");
        assert_eq!(format_compact_for(1_506_489, true), "100w+");
        assert_eq!(format_compact_for(12, false), "12");
        assert_eq!(format_compact_for(5_000, false), "999+");
        assert_eq!(format_compact_for(19_430, false), "19K+");
        assert_eq!(format_compact_for(1_506_489, false), "1506K+");
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(250_000), "04:10");
    }

    #[test]
    fn replay_gain_is_shifted_and_peak_limited() {
        // -10.5 dB to -18 LUFS is -6.5 dB to -14 LUFS.
        assert_eq!(replay_gain_mb(-10.5, Some(1.0)), Some(-650));
        // A quiet track would be boosted 6 dB, but its peak allows only ~3 dB.
        assert_eq!(replay_gain_mb(2.0, Some(0.7)), Some(310));
        assert_eq!(loudness_db_gain_mb(5.2), Some(-520));
        assert!((gain_factor(Some(-600)) - 0.501).abs() < 0.001);
        assert_eq!(gain_factor(None), 1.0);
    }
}
