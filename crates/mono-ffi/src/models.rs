//! Plain records handed to the app.

use std::time::Duration;

use mono_audio::PlaybackState;
use mono_core::{Album, Artist, Quality, Track, TrackKey};
use mono_runtime::state::{AppState, Load};

use crate::RepeatMode;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TrackItem {
    /// Stable machine key of the platform, e.g. `netease`.
    pub provider: String,
    pub id: String,
    pub name: String,
    pub alias: Option<String>,
    /// Every artist's name, joined.
    pub artists: String,
    pub artist_list: Vec<ArtistItem>,
    pub album: String,
    pub album_id: String,
    pub cover_url: Option<String>,
    pub duration_ms: u64,
    pub vip: bool,
    /// Names the song in the liked set.
    pub like_key: String,
}

impl From<&Track> for TrackItem {
    fn from(t: &Track) -> Self {
        Self {
            provider: t.key.provider.key().to_string(),
            id: t.key.id.clone(),
            name: t.name.clone(),
            alias: t.alias.clone(),
            artists: t.artist_names(),
            artist_list: t
                .artists
                .iter()
                .map(|a| ArtistItem {
                    id: a.id.clone(),
                    name: a.name.clone(),
                })
                .collect(),
            album: t.album.name.clone(),
            album_id: t.album.id.clone(),
            cover_url: t.album.cover_url.clone(),
            duration_ms: t.duration_ms,
            vip: t.vip,
            like_key: format!(
                "{}:{}",
                t.key.provider.key(),
                t.key.provider.like_key(&t.key.id)
            ),
        }
    }
}

impl From<TrackItem> for Track {
    fn from(t: TrackItem) -> Self {
        Self {
            key: TrackKey {
                provider: crate::pages::provider_of(&t.provider),
                id: t.id,
            },
            name: t.name,
            alias: t.alias,
            artists: t
                .artist_list
                .into_iter()
                .map(|a| Artist {
                    id: a.id,
                    name: a.name,
                })
                .collect(),
            album: Album {
                id: t.album_id,
                name: t.album,
                cover_url: t.cover_url,
            },
            duration_ms: t.duration_ms,
            vip: t.vip,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ArtistItem {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AudioQuality {
    Standard,
    Higher,
    Lossless,
    HiRes,
}

impl From<Quality> for AudioQuality {
    fn from(q: Quality) -> Self {
        match q {
            Quality::Standard => Self::Standard,
            Quality::Higher => Self::Higher,
            Quality::Lossless => Self::Lossless,
            Quality::HiRes => Self::HiRes,
        }
    }
}

impl From<AudioQuality> for Quality {
    fn from(q: AudioQuality) -> Self {
        match q {
            AudioQuality::Standard => Self::Standard,
            AudioQuality::Higher => Self::Higher,
            AudioQuality::Lossless => Self::Lossless,
            AudioQuality::HiRes => Self::HiRes,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct UserItem {
    pub nickname: String,
    pub avatar_url: Option<String>,
}

/// An account saved for a platform; one can switch to it without signing in.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProfileItem {
    pub id: String,
    pub nickname: String,
    pub avatar_url: Option<String>,
    pub active: bool,
}

/// A platform of the app.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AccountItem {
    /// Platform key, e.g. `netease`.
    pub provider: String,
    /// Its name in the current language.
    pub name: String,
    /// `None` when signed out.
    pub user: Option<UserItem>,
    pub profiles: Vec<ProfileItem>,
    /// The platform rejected the saved session: ask to sign in again.
    pub expired: bool,
    pub has_daily: bool,
    pub has_radio: bool,
    pub has_saved_albums: bool,
    pub login: LoginOptions,
    /// The logo as a one-coloured SVG.
    pub icon: String,
    /// A track's web page; `{id}` is its id and `{key}` its like key.
    pub track_url: Option<String>,
    /// Package of the platform's own app.
    pub app: Option<String>,
}

/// How one can sign in besides taking an account over from a computer.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct LoginOptions {
    pub sms: bool,
    pub password: bool,
    pub qr: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PlayState {
    Idle,
    Loading,
    Playing,
    Paused,
    Ended,
    Failed,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PlayerState {
    pub track: Option<TrackItem>,
    pub state: PlayState,
    pub position_ms: u64,
    /// While playing: the position only advances after this, when the sound arrives.
    pub starts_in_ms: u32,
    pub duration_ms: u64,
    /// How fast the position advances.
    pub speed: f32,
    pub repeat_mode: RepeatMode,
    pub queue_index: u32,
    pub queue_len: u32,
    /// The quality actually streaming.
    pub quality: Option<AudioQuality>,
    /// Name of the platform that plays this track instead of its own.
    pub substitute: Option<String>,
    /// "100w+": how many people like the track.
    pub like_count: Option<String>,
}

impl PlayerState {
    pub(crate) fn of(app: &AppState) -> Self {
        let status = &app.status;
        let track = app.current_track();
        let playhead = app.playhead();
        let duration_ms = match status.duration.as_millis() as u64 {
            0 => track.map_or(0, |t| t.duration_ms),
            ms => ms,
        };
        Self {
            track: track.map(TrackItem::from),
            state: match status.state {
                PlaybackState::Idle => PlayState::Idle,
                PlaybackState::Loading => PlayState::Loading,
                PlaybackState::Playing => PlayState::Playing,
                PlaybackState::Paused => PlayState::Paused,
                PlaybackState::Ended => PlayState::Ended,
                PlaybackState::Error(_) => PlayState::Failed,
            },
            position_ms: playhead.position.as_millis() as u64,
            starts_in_ms: playhead.starts_in.as_millis() as u32,
            duration_ms,
            speed: app.settings.speed,
            repeat_mode: app.settings.mode.into(),
            queue_index: app.queue.current_index().unwrap_or(0) as u32,
            queue_len: app.queue.len() as u32,
            quality: app.stream_quality.map(AudioQuality::from),
            substitute: app
                .current_substitute
                .map(|(pid, _)| pid.name().into_owned()),
            like_count: app.like_count.clone(),
        }
    }

    /// Whether anything but steady progress since `sent` changed.
    pub(crate) fn differs_from(&self, sent: &Self, elapsed: Duration, drift_ms: i64) -> bool {
        // Where an uninterrupted voice would be, also before it starts.
        let line = |p: &Self| p.position_ms as i64 - (p.starts_in_ms as f32 * p.speed) as i64;
        let mut expected = line(sent);
        if sent.state == PlayState::Playing {
            expected += elapsed.mul_f32(sent.speed).as_millis() as i64;
        }
        if (line(self) - expected).abs() > drift_ms {
            return true;
        }
        let same_position = Self {
            position_ms: sent.position_ms,
            starts_in_ms: sent.starts_in_ms,
            ..self.clone()
        };
        same_position != *sent
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum LoadStatus {
    Loading,
    Ready,
    Failed {
        error: String,
        /// The platform's page the user must complete before trying again.
        verify_url: Option<String>,
    },
}

impl LoadStatus {
    pub(crate) fn of<T>(load: &Load<T>) -> Self {
        match load {
            Load::Idle | Load::Loading => Self::Loading,
            Load::Ready(_) => Self::Ready,
            Load::Failed(error) => Self::Failed {
                error: error.clone(),
                verify_url: None,
            },
        }
    }
}
