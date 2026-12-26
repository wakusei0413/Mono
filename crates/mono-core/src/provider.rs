//! The interface every music platform implements.
//!
//! Only a handful of methods are mandatory (identity, capabilities, search,
//! playlist, stream). Everything platform-specific has a default that returns
//! [`Unsupported`], and [`MusicProvider::capabilities`] tells the UI which
//! entries to show, so a new platform only implements what it really has.

use std::borrow::Cow;
use std::fmt;

use anyhow::Result;
use async_trait::async_trait;
use rust_i18n::t;
use serde::{Deserialize, Serialize};

use crate::{
    AlbumSummary, ArtistSummary, Chapter, Chart, ChartSummary, Comment, CommentPage, HomeSection,
    Lyrics, PlaybackRoute, Playlist, PlaylistSummary, ProviderId, Quality, SearchKind, SearchPage,
    Track, UserProfile,
};

// ---------------------------------------------------------------- unsupported

/// Error returned by trait methods a platform doesn't implement. The UI
/// treats it as "hide this", never as a failure to report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported(pub &'static str);

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", t!("error.unsupported", what = t!(self.0)))
    }
}

impl std::error::Error for Unsupported {}

/// `Err(Unsupported(what))`, for default trait methods.
pub fn unsupported<T>(what: &'static str) -> Result<T> {
    Err(Unsupported(what).into())
}

/// Trimmed, de-duplicated, non-empty keywords (at most `max`), for
/// [`MusicProvider::hot_searches`] / [`MusicProvider::search_suggestions`].
pub fn clean_keywords<I, S>(items: I, max: usize) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out: Vec<String> = Vec::new();
    for s in items {
        let s = s.as_ref().trim();
        if !s.is_empty() && !out.iter().any(|o| o == s) {
            out.push(s.to_string());
            if out.len() >= max {
                break;
            }
        }
    }
    out
}

/// Whether `e` is (or wraps) an [`Unsupported`] error.
pub fn is_unsupported(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Unsupported>().is_some()
}

// ---------------------------------------------------------------- session expiry

/// The platform rejected the saved session (cookie / token expired or
/// revoked). The desktop asks the user to sign in to that platform again;
/// other platforms keep working.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionExpired(pub String);

impl fmt::Display for SessionExpired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", t!("error.session_expired", detail = self.0))
    }
}

impl std::error::Error for SessionExpired {}

/// Whether `e` is (or wraps) a [`SessionExpired`] error.
pub fn is_session_expired(e: &anyhow::Error) -> bool {
    e.downcast_ref::<SessionExpired>().is_some()
}

/// Shared "the signed-in session was rejected" and "the session credentials
/// were silently renewed" flags for a provider. The provider raises `expired`
/// where it sees an unrecoverable auth failure and `updated` whenever it
/// refreshes tokens in memory; the app polls [`MusicProvider::session_health`]
/// so every failing call path leads to one re-login prompt and every silent
/// renewal is persisted to disk promptly.
#[derive(Debug, Default)]
pub struct SessionHealth {
    expired: std::sync::atomic::AtomicBool,
    updated: std::sync::atomic::AtomicBool,
}

impl SessionHealth {
    /// Raise the flag and return the matching error.
    pub fn expired(&self, detail: impl Into<String>) -> anyhow::Error {
        self.expired
            .store(true, std::sync::atomic::Ordering::Relaxed);
        SessionExpired(detail.into()).into()
    }

    pub fn is_expired(&self) -> bool {
        self.expired.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Clear after a new or renewed session was established.
    pub fn reset(&self) {
        self.expired
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// Notify the host that in-memory session credentials changed (e.g. a
    /// silent token refresh) and should be persisted to disk.
    pub fn mark_updated(&self) {
        self.updated
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Consume the pending persistence flag.
    pub fn take_updated(&self) -> bool {
        self.updated
            .swap(false, std::sync::atomic::Ordering::Relaxed)
    }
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
    /// Creating playlists and adding/removing tracks in user-owned playlists.
    PlaylistWrite,
    /// Endless radio: a personal station (私人 FM) and similar-song radio.
    Radio,
    /// Official song popularity / heat charts (排行榜).
    Charts,
}

/// A set of [`Capability`] values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum QrVariant {
    /// The platform's own app.
    App,
    Qq,
    WeChat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LoginMethod {
    /// Scan a QR code with a phone app.
    Qr(QrVariant),
    /// Account (phone number or email) and password, via [`MusicProvider::login_with`].
    Password,
    /// Phone number and an SMS code from [`MusicProvider::login_send_code`].
    SmsCode,
    /// Paste browser Cookie / Request Headers / cURL (e.g. YouTube Music).
    BrowserCookie,
    /// OAuth 2.0 authorization code with PKCE in the system browser
    /// (Spotify, Apple Music).
    OAuthPkce,
}

impl LoginMethod {
    pub fn label(self) -> Cow<'static, str> {
        match self {
            LoginMethod::Qr(QrVariant::App) => t!("login_method.qr_app"),
            LoginMethod::Qr(QrVariant::Qq) => t!("login_method.qr_qq"),
            LoginMethod::Qr(QrVariant::WeChat) => t!("login_method.qr_wechat"),
            LoginMethod::Password => t!("login_method.password"),
            LoginMethod::SmsCode => t!("login_method.sms"),
            LoginMethod::BrowserCookie => t!("login_method.browser_cookie"),
            LoginMethod::OAuthPkce => t!("login_method.oauth"),
        }
    }

    pub fn scan_hint(self, provider_name: &str) -> String {
        let provider = provider_name;
        match self {
            LoginMethod::Qr(QrVariant::App) => {
                t!("login_hint.qr_app", provider = provider).into_owned()
            }
            LoginMethod::Qr(QrVariant::Qq) => t!("login_hint.qr_qq").into_owned(),
            LoginMethod::Qr(QrVariant::WeChat) => t!("login_hint.qr_wechat").into_owned(),
            LoginMethod::Password => t!("login_hint.password", provider = provider).into_owned(),
            LoginMethod::SmsCode => t!("login_hint.sms", provider = provider).into_owned(),
            LoginMethod::BrowserCookie => {
                t!("login_hint.browser_cookie", provider = provider).into_owned()
            }
            LoginMethod::OAuthPkce => t!("login_hint.oauth", provider = provider).into_owned(),
        }
    }
}

/// How a QR code is delivered to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QrImage {
    /// Text/URL to be encoded into a QR matrix locally.
    Text(String),
    /// Encoded image bytes returned by the platform (QQ: PNG, WeChat: JPEG).
    Image(Vec<u8>),
}

/// A sign-in attempt in progress, returned by [`MusicProvider::login_start`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoginChallenge {
    Qr {
        /// Provider-defined handle for polling.
        key: String,
        image: QrImage,
    },
    /// User pastes browser Cookie / raw Request Headers / cURL command and
    /// submits it to [`MusicProvider::login_complete`].
    Cookie {
        /// URL to open in the system browser for signing in.
        open_url: String,
        /// Step-by-step guidance shown in the dialog.
        instructions: String,
        /// Input placeholder text.
        placeholder: String,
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

/// What the user typed for [`LoginMethod::Password`] / [`LoginMethod::SmsCode`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Credentials {
    Password {
        /// Phone number or email.
        account: String,
        password: String,
        /// Calling code without `+`, e.g. `86`.
        country_code: String,
    },
    SmsCode {
        phone: String,
        code: String,
        country_code: String,
    },
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credentials::Password { .. } => f.write_str("Credentials::Password(..)"),
            Credentials::SmsCode { .. } => f.write_str("Credentials::SmsCode(..)"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// What makes the platform recognize this device, without the account.
    /// The app keeps it for good and hands it to every new client through
    /// [`Self::import_session`], so signing in again doesn't look like a new
    /// device.
    fn device(&self) -> Option<String> {
        None
    }
    /// The provider's session-expiry flag, if it detects expiry.
    fn session_health(&self) -> Option<&SessionHealth> {
        None
    }
    /// The platform's own page where the user has to prove they are human
    /// before the last rejected request works. Returned once per rejection.
    fn take_verification_url(&self) -> Option<String> {
        None
    }
    /// Silently renew the session if the platform supports it (e.g. QQ
    /// Music's `refresh_key`). Called periodically while signed in. Returns
    /// [`SessionExpired`] when the session can no longer be renewed.
    async fn keep_alive(&self) -> Result<()> {
        Ok(())
    }

    // ---- login

    /// Begin signing in with one of `capabilities().login_methods`.
    async fn login_start(&self, _method: LoginMethod) -> Result<LoginChallenge> {
        unsupported("unsupported.login")
    }
    /// Poll a QR challenge.
    async fn login_poll(&self, _challenge: &LoginChallenge) -> Result<LoginStatus> {
        unsupported("unsupported.login")
    }
    /// Finish an OAuth challenge with the `code` from the redirect.
    async fn login_complete(&self, _challenge: &LoginChallenge, _code: &str) -> Result<()> {
        unsupported("unsupported.oauth")
    }
    /// Send an SMS code for [`LoginMethod::SmsCode`].
    async fn login_send_code(&self, _phone: &str, _country_code: &str) -> Result<()> {
        unsupported("unsupported.login_method")
    }
    /// Sign in with a password or an SMS code.
    async fn login_with(&self, _credentials: &Credentials) -> Result<()> {
        unsupported("unsupported.login_method")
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

    /// Keywords trending on the platform, for the empty search box.
    async fn hot_searches(&self) -> Result<Vec<String>> {
        unsupported("unsupported.hot_searches")
    }
    /// Autocomplete keywords for what is typed in the search box.
    async fn search_suggestions(&self, _keyword: &str) -> Result<Vec<String>> {
        unsupported("unsupported.suggestions")
    }

    /// [`Capability::Home`]
    async fn home(&self) -> Result<Vec<HomeSection>> {
        unsupported("unsupported.home")
    }
    /// Further recommendations for the endless home page, a new batch for
    /// each `page` (from 0). Platforms without a paged source leave this out;
    /// the app then keeps going with songs similar to the ones shown.
    /// [`Capability::Home`]
    async fn home_more(&self, _page: u32) -> Result<Vec<HomeSection>> {
        unsupported("unsupported.home")
    }
    /// Official song popularity / heat charts offered by this platform.
    /// [`Capability::Charts`]
    async fn charts(&self) -> Result<Vec<ChartSummary>> {
        unsupported("unsupported.charts")
    }
    /// Full ranked tracks of one chart from [`MusicProvider::charts`].
    /// [`Capability::Charts`]
    async fn chart(&self, _id: &str) -> Result<Chart> {
        unsupported("unsupported.charts")
    }
    /// [`Capability::Daily`]
    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        unsupported("unsupported.daily")
    }
    /// The next batch of a radio station. `seed` is `None` for the user's
    /// personal station (私人 FM), or a track id for songs similar to it.
    /// Called repeatedly; each call may return different tracks.
    /// [`Capability::Radio`]
    async fn radio(&self, _seed: Option<&str>) -> Result<Vec<Track>> {
        unsupported("unsupported.radio")
    }
    /// [`Capability::UserPlaylists`]
    async fn user_playlists(&self, _user_id: &str) -> Result<Vec<PlaylistSummary>> {
        unsupported("unsupported.playlists")
    }
    /// [`Capability::Albums`]
    async fn album(&self, _id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        unsupported("unsupported.album")
    }
    /// An artist and their popular tracks. [`Capability::Artists`]
    async fn artist(&self, _id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        unsupported("unsupported.artist")
    }
    /// Subsequent pages of an artist's tracks / uploads when the platform
    /// paginates beyond the initial [`MusicProvider::artist`] response.
    async fn artist_tracks(&self, _id: &str, _offset: u32, _limit: u32) -> Result<Vec<Track>> {
        unsupported("unsupported.artist")
    }
    /// An artist's albums, newest first. [`Capability::ArtistAlbums`]
    async fn artist_albums(&self, _id: &str) -> Result<Vec<AlbumSummary>> {
        unsupported("unsupported.artist_albums")
    }

    // ---- playback (required: stream)

    /// How to play the track: a stream for Mono's engine, or a hand-off to
    /// an official SDK.
    async fn stream(&self, track_id: &str, quality: Quality) -> Result<PlaybackRoute>;
    /// Qualities this account can actually play for the track (empty when the
    /// track is unavailable, e.g. no copyright). [`Capability::Qualities`]
    async fn track_qualities(&self, _track_id: &str) -> Result<Vec<Quality>> {
        unsupported("unsupported.qualities")
    }
    /// [`Capability::Lyrics`]
    async fn lyrics(&self, _track_id: &str) -> Result<Lyrics> {
        unsupported("unsupported.lyrics")
    }
    /// Titled sections of the track (Bilibili's 分段章节), in order.
    async fn chapters(&self, _track_id: &str) -> Result<Vec<Chapter>> {
        unsupported("unsupported.chapters")
    }

    // ---- library

    /// The id under which `track_id` counts as liked. Platforms that like a
    /// whole item for several tracks (a Bilibili video with several parts)
    /// map each of them to the same key; [`MusicProvider::liked_track_ids`]
    /// returns these keys.
    fn like_key(&self, track_id: &str) -> String {
        track_id.to_string()
    }
    /// [`Capability::LikedTracks`]
    async fn liked_track_ids(&self, _user_id: &str) -> Result<Vec<String>> {
        unsupported("unsupported.liked")
    }
    /// [`Capability::Like`]
    async fn set_liked(&self, _track_id: &str, _liked: bool) -> Result<()> {
        unsupported("unsupported.like")
    }
    /// Subscribe to (collect) someone else's playlist. [`Capability::SubscribePlaylist`]
    async fn set_playlist_subscribed(&self, _playlist_id: &str, _subscribed: bool) -> Result<()> {
        unsupported("unsupported.subscribe_playlist")
    }
    /// Create a new user-owned playlist. [`Capability::PlaylistWrite`]
    async fn create_playlist(&self, _name: &str) -> Result<PlaylistSummary> {
        unsupported("unsupported.create_playlist")
    }
    /// Add a track to a user-owned playlist. [`Capability::PlaylistWrite`]
    async fn add_to_playlist(&self, _playlist_id: &str, _track_id: &str) -> Result<()> {
        unsupported("unsupported.add_to_playlist")
    }
    /// Remove a track from a user-owned playlist. [`Capability::PlaylistWrite`]
    async fn remove_from_playlist(&self, _playlist_id: &str, _track_id: &str) -> Result<()> {
        unsupported("unsupported.remove_from_playlist")
    }
    /// [`Capability::SavedAlbums`]
    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        unsupported("unsupported.saved_albums")
    }
    /// [`Capability::SavedAlbums`]
    async fn set_album_saved(&self, _album_id: &str, _saved: bool) -> Result<()> {
        unsupported("unsupported.save_album")
    }
    /// [`Capability::FollowedArtists`]
    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        unsupported("unsupported.followed_artists")
    }
    /// [`Capability::FollowedArtists`]
    async fn set_artist_followed(&self, _artist_id: &str, _followed: bool) -> Result<()> {
        unsupported("unsupported.follow_artist")
    }

    // ---- social

    /// How many people liked the track: (count, display text). [`Capability::LikeCount`]
    async fn track_like_count(&self, _track_id: &str) -> Result<(u64, String)> {
        unsupported("unsupported.like_count")
    }
    /// Track comments; `offset == 0` also returns the highlighted ones.
    /// [`Capability::Comments`]
    async fn comments(&self, _track_id: &str, _offset: u32, _limit: u32) -> Result<CommentPage> {
        unsupported("unsupported.comments")
    }
    /// [`Capability::CommentWrite`]
    async fn set_comment_liked(
        &self,
        _track_id: &str,
        _comment_id: &str,
        _liked: bool,
    ) -> Result<()> {
        unsupported("unsupported.comment_like")
    }
    /// [`Capability::CommentWrite`]
    async fn post_comment(&self, _track_id: &str, _content: &str) -> Result<Comment> {
        unsupported("unsupported.post_comment")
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
        let e = unsupported::<()>("unsupported.comments").unwrap_err();
        assert!(is_unsupported(&e));
        assert!(is_unsupported(&e.context("loading comments")));
        assert!(!is_unsupported(&anyhow::anyhow!("network")));
    }

    #[test]
    fn unsupported_message_is_localized() {
        rust_i18n::set_locale("en");
        assert_eq!(
            Unsupported("unsupported.comments").to_string(),
            "Not supported by this platform: comments"
        );
        rust_i18n::set_locale("zh-CN");
    }

    #[test]
    fn session_health_tracks_expiry_and_updates() {
        let h = SessionHealth::default();
        assert!(!h.is_expired());
        assert!(!h.take_updated());

        let err = h.expired("token rejected");
        assert!(is_session_expired(&err));
        assert!(h.is_expired());

        h.reset();
        assert!(!h.is_expired());

        h.mark_updated();
        assert!(h.take_updated());
        assert!(!h.take_updated());
    }
}
