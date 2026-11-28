//! The interface every music platform implements.
//!
//! Only a handful of methods are mandatory (identity, capabilities, search,
//! playlist, stream). Everything platform-specific has a default that returns
//! [`Unsupported`], and [`MusicProvider::capabilities`] tells the UI which
//! entries to show, so a new platform only implements what it really has.

use std::fmt;

use anyhow::Result;
use async_trait::async_trait;

use crate::{
    AlbumSummary, ArtistSummary, Comment, CommentPage, HomeSection, Lyrics, PlaybackRoute,
    Playlist, PlaylistSummary, ProviderId, Quality, SearchKind, SearchPage, Track, UserProfile,
};

// ---------------------------------------------------------------- unsupported

/// Error returned by trait methods a platform doesn't implement. The UI
/// treats it as "hide this", never as a failure to report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported(pub &'static str);

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "该平台不支持：{}", self.0)
    }
}

impl std::error::Error for Unsupported {}

/// `Err(Unsupported(what))`, for default trait methods.
pub fn unsupported<T>(what: &'static str) -> Result<T> {
    Err(Unsupported(what).into())
}

/// Whether `e` is (or wraps) an [`Unsupported`] error.
pub fn is_unsupported(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Unsupported>().is_some()
}

// ---------------------------------------------------------------- capabilities

/// A feature a platform may or may not offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Capability {
    /// Curated home page (精选).
    Home,
    /// 每日推荐.
    Daily,
    /// The user's own and collected playlists.
    UserPlaylists,
    /// "我喜欢的音乐": a liked-tracks list.
    LikedTracks,
    /// Liking / unliking a track.
    Like,
    /// Collecting someone else's playlist.
    SubscribePlaylist,
    /// Saved albums (and saving / unsaving).
    SavedAlbums,
    /// Followed artists (and following / unfollowing).
    FollowedArtists,
    /// Album pages.
    Albums,
    /// Artist pages (popular tracks).
    Artists,
    /// An artist's discography.
    ArtistAlbums,
    /// Synced lyrics.
    Lyrics,
    /// Per-account playable qualities.
    Qualities,
    /// Reading comments.
    Comments,
    /// Posting and liking comments.
    CommentWrite,
    /// The number of people who liked a track.
    LikeCount,
}

/// A set of [`Capability`] values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities(u32);

impl Capabilities {
    pub const NONE: Self = Self(0);

    pub const fn of(caps: &[Capability]) -> Self {
        let mut bits = 0u32;
        let mut i = 0;
        while i < caps.len() {
            bits |= 1 << caps[i] as u8;
            i += 1;
        }
        Self(bits)
    }

    pub const fn has(self, cap: Capability) -> bool {
        self.0 & (1 << cap as u8) != 0
    }
}

/// What a platform offers, and how users sign in to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCapabilities {
    /// Whether the platform uses account sign-in (false for local files).
    pub requires_login: bool,
    /// Sign-in methods, in the order the login dialog offers them.
    pub login_methods: &'static [LoginMethod],
    pub features: Capabilities,
}

impl ProviderCapabilities {
    pub const fn has(&self, cap: Capability) -> bool {
        self.features.has(cap)
    }
}

impl Default for ProviderCapabilities {
    /// A signed-in platform offering only search, playlists and playback.
    fn default() -> Self {
        Self {
            requires_login: true,
            login_methods: &[],
            features: Capabilities::NONE,
        }
    }
}

// ---------------------------------------------------------------- login

/// Which app's scanner a QR code is meant for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QrVariant {
    /// The platform's own app.
    App,
    Qq,
    WeChat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoginMethod {
    /// Scan a QR code with a phone app.
    Qr(QrVariant),
    /// OAuth 2.0 authorization code with PKCE in the system browser
    /// (Spotify, Apple Music).
    OAuthPkce,
}

impl LoginMethod {
    pub fn label(self) -> &'static str {
        match self {
            LoginMethod::Qr(QrVariant::App) => "扫码登录",
            LoginMethod::Qr(QrVariant::Qq) => "QQ 扫码",
            LoginMethod::Qr(QrVariant::WeChat) => "微信扫码",
            LoginMethod::OAuthPkce => "浏览器登录",
        }
    }

    pub fn scan_hint(self, provider_name: &str) -> String {
        match self {
            LoginMethod::Qr(QrVariant::App) => format!("打开{provider_name} App，扫码登录"),
            LoginMethod::Qr(QrVariant::Qq) => "打开手机 QQ，扫码登录".into(),
            LoginMethod::Qr(QrVariant::WeChat) => "打开微信，扫码登录".into(),
            LoginMethod::OAuthPkce => format!("在浏览器中登录{provider_name}"),
        }
    }
}

/// How a QR code is delivered to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrImage {
    /// Text/URL to be encoded into a QR matrix locally.
    Text(String),
    /// Raw PNG image bytes returned by the platform.
    Png(Vec<u8>),
}

/// A sign-in attempt in progress, returned by [`MusicProvider::login_start`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginChallenge {
    Qr {
        /// Provider-defined handle for polling.
        key: String,
        image: QrImage,
    },
    OAuth {
        /// Page to open in the system browser.
        authorize_url: String,
        /// Where the browser is sent back with `?code=...&state=...`.
        redirect_uri: String,
        state: String,
        /// PKCE code verifier, kept until the code is exchanged.
        verifier: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginStatus {
    Waiting,
    Scanned { nickname: Option<String> },
    Confirmed,
    Expired,
    Failed(String),
}

// ---------------------------------------------------------------- provider

/// Metadata side of a music platform: login, browsing, search, lyrics and
/// playback routing. Actual audio decoding lives in `mono-audio`.
#[async_trait]
pub trait MusicProvider: Send + Sync {
    fn id(&self) -> ProviderId;
    fn capabilities(&self) -> ProviderCapabilities;

    // ---- session

    /// Opaque session blob (cookies / tokens) for persistence.
    fn export_session(&self) -> Option<String> {
        None
    }
    fn import_session(&self, _session: &str) {}
    fn is_logged_in(&self) -> bool {
        false
    }
    fn logout(&self) {}

    // ---- login

    /// Begin signing in with one of `capabilities().login_methods`.
    async fn login_start(&self, _method: LoginMethod) -> Result<LoginChallenge> {
        unsupported("登录")
    }
    /// Poll a QR challenge.
    async fn login_poll(&self, _challenge: &LoginChallenge) -> Result<LoginStatus> {
        unsupported("登录")
    }
    /// Finish an OAuth challenge with the `code` from the redirect.
    async fn login_complete(&self, _challenge: &LoginChallenge, _code: &str) -> Result<()> {
        unsupported("浏览器登录")
    }
    async fn current_user(&self) -> Result<Option<UserProfile>> {
        Ok(None)
    }

    // ---- browse (required: search, playlist)

    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        offset: u32,
        limit: u32,
    ) -> Result<SearchPage>;
    async fn playlist(&self, id: &str) -> Result<Playlist>;

    /// [`Capability::Home`]
    async fn home(&self) -> Result<Vec<HomeSection>> {
        unsupported("精选")
    }
    /// [`Capability::Daily`]
    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        unsupported("每日推荐")
    }
    /// [`Capability::UserPlaylists`]
    async fn user_playlists(&self, _user_id: &str) -> Result<Vec<PlaylistSummary>> {
        unsupported("歌单")
    }
    /// [`Capability::Albums`]
    async fn album(&self, _id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        unsupported("专辑")
    }
    /// An artist and their popular tracks. [`Capability::Artists`]
    async fn artist(&self, _id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        unsupported("歌手")
    }
    /// An artist's albums, newest first. [`Capability::ArtistAlbums`]
    async fn artist_albums(&self, _id: &str) -> Result<Vec<AlbumSummary>> {
        unsupported("歌手专辑")
    }

    // ---- playback (required: stream)

    /// How to play the track: a stream for Mono's engine, or a hand-off to
    /// an official SDK.
    async fn stream(&self, track_id: &str, quality: Quality) -> Result<PlaybackRoute>;
    /// Qualities this account can actually play for the track (empty when the
    /// track is unavailable, e.g. no copyright). [`Capability::Qualities`]
    async fn track_qualities(&self, _track_id: &str) -> Result<Vec<Quality>> {
        unsupported("音质选择")
    }
    /// [`Capability::Lyrics`]
    async fn lyrics(&self, _track_id: &str) -> Result<Lyrics> {
        unsupported("歌词")
    }

    // ---- library

    /// [`Capability::LikedTracks`]
    async fn liked_track_ids(&self, _user_id: &str) -> Result<Vec<String>> {
        unsupported("我喜欢的音乐")
    }
    /// [`Capability::Like`]
    async fn set_liked(&self, _track_id: &str, _liked: bool) -> Result<()> {
        unsupported("喜欢")
    }
    /// Subscribe to (collect) someone else's playlist. [`Capability::SubscribePlaylist`]
    async fn set_playlist_subscribed(&self, _playlist_id: &str, _subscribed: bool) -> Result<()> {
        unsupported("收藏歌单")
    }
    /// [`Capability::SavedAlbums`]
    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        unsupported("收藏的专辑")
    }
    /// [`Capability::SavedAlbums`]
    async fn set_album_saved(&self, _album_id: &str, _saved: bool) -> Result<()> {
        unsupported("收藏专辑")
    }
    /// [`Capability::FollowedArtists`]
    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        unsupported("关注的歌手")
    }
    /// [`Capability::FollowedArtists`]
    async fn set_artist_followed(&self, _artist_id: &str, _followed: bool) -> Result<()> {
        unsupported("关注歌手")
    }

    // ---- social

    /// How many people liked the track: (count, display text). [`Capability::LikeCount`]
    async fn track_like_count(&self, _track_id: &str) -> Result<(u64, String)> {
        unsupported("红心数")
    }
    /// Track comments; `offset == 0` also returns the highlighted ones.
    /// [`Capability::Comments`]
    async fn comments(&self, _track_id: &str, _offset: u32, _limit: u32) -> Result<CommentPage> {
        unsupported("评论")
    }
    /// [`Capability::CommentWrite`]
    async fn set_comment_liked(
        &self,
        _track_id: &str,
        _comment_id: &str,
        _liked: bool,
    ) -> Result<()> {
        unsupported("评论点赞")
    }
    /// [`Capability::CommentWrite`]
    async fn post_comment(&self, _track_id: &str, _content: &str) -> Result<Comment> {
        unsupported("发表评论")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_set() {
        let c = Capabilities::of(&[Capability::Home, Capability::LikeCount]);
        assert!(c.has(Capability::Home));
        assert!(c.has(Capability::LikeCount));
        assert!(!c.has(Capability::Daily));
        assert!(!Capabilities::NONE.has(Capability::Home));
    }

    #[test]
    fn unsupported_is_detectable() {
        let e = unsupported::<()>("评论").unwrap_err();
        assert!(is_unsupported(&e));
        assert!(is_unsupported(&e.context("loading comments")));
        assert!(!is_unsupported(&anyhow::anyhow!("network")));
    }
}
