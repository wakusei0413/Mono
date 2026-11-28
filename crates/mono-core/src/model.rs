use serde::{Deserialize, Serialize};

/// Identifies which music platform an item came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ProviderId {
    NetEase,
    QqMusic,
    Spotify,
    AppleMusic,
    Bilibili,
    Local,
}

impl ProviderId {
    /// Every platform Mono plans to support, in display order.
    pub const ALL: [ProviderId; 6] = [
        ProviderId::NetEase,
        ProviderId::QqMusic,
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
            ProviderId::Spotify => "spotify",
            ProviderId::AppleMusic => "applemusic",
            ProviderId::Bilibili => "bilibili",
            ProviderId::Local => "local",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    pub fn name(self) -> &'static str {
        match self {
            ProviderId::NetEase => "网易云音乐",
            ProviderId::QqMusic => "QQ 音乐",
            ProviderId::Spotify => "Spotify",
            ProviderId::AppleMusic => "Apple Music",
            ProviderId::Bilibili => "哔哩哔哩",
            ProviderId::Local => "本地音乐",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            ProviderId::NetEase => "扫码登录，同步歌单、每日推荐与红心",
            ProviderId::QqMusic => "QQ 音乐账号与歌单",
            ProviderId::Spotify => "通过官方 SDK 播放（需 Premium）",
            ProviderId::AppleMusic => "通过 MusicKit 播放（需订阅）",
            ProviderId::Bilibili => "收听视频中的音乐与二创作品",
            ProviderId::Local => "本机文件夹中的音乐，支持无损格式",
        }
    }

    /// Brand-ish accent used for badges, as `0xRRGGBB`.
    pub fn color(self) -> u32 {
        match self {
            ProviderId::NetEase => 0xe60026,
            ProviderId::QqMusic => 0x31c27c,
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

    pub fn label(self) -> &'static str {
        match self {
            SearchKind::Tracks => "单曲",
            SearchKind::Playlists => "歌单",
            SearchKind::Albums => "专辑",
            SearchKind::Artists => "歌手",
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
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => "999+".into(),
        10_000..=99_999 => format!("{}w+", n / 10_000),
        100_000..=999_999 => "10w+".into(),
        _ => "100w+".into(),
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
    pub fn label(self) -> &'static str {
        match self {
            Quality::Standard => "标准",
            Quality::Higher => "极高",
            Quality::Lossless => "无损",
            Quality::HiRes => "Hi-Res",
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
}

/// Which playback engine plays a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum BackendKind {
    /// Mono's own rodio/symphonia engine (NetEase, QQ Music, Bilibili, local files).
    #[default]
    Engine,
    /// Spotify's official SDK / Connect (DRM-protected audio).
    Spotify,
    /// Apple MusicKit (DRM-protected audio).
    MusicKit,
}

impl BackendKind {
    pub fn name(self) -> &'static str {
        match self {
            BackendKind::Engine => "Mono",
            BackendKind::Spotify => "Spotify",
            BackendKind::MusicKit => "Apple Music",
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
        assert_eq!(format_compact(12), "12");
        assert_eq!(format_compact(5_000), "999+");
        assert_eq!(format_compact(19_430), "1w+");
        assert_eq!(format_compact(1_506_489), "100w+");
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(250_000), "04:10");
    }
}
