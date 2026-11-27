use serde::{Deserialize, Serialize};

/// Identifies which music platform an item came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderId {
    NetEase,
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
}

/// A resolved, directly fetchable audio stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamInfo {
    pub url: String,
    pub bitrate: u64,
    pub size: u64,
    pub format: String,
    /// Only a preview clip is available (e.g. VIP track without membership).
    pub trial: bool,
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
    fn durations() {
        assert_eq!(format_duration(250_000), "04:10");
    }
}
