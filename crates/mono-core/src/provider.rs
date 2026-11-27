use anyhow::Result;
use async_trait::async_trait;

use crate::{
    AlbumSummary, ArtistSummary, Comment, CommentPage, HomeSection, Lyrics, Playlist,
    PlaylistSummary, ProviderId, Quality, SearchKind, SearchPage, StreamInfo, Track, UserProfile,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrLogin {
    pub key: String,
    /// Content to encode into the QR code.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrStatus {
    Waiting,
    Scanned { nickname: Option<String> },
    Confirmed,
    Expired,
    Failed(String),
}

/// Metadata side of a music platform: login, browsing, search, lyrics and
/// stream URL resolution. Actual audio decoding lives in `mono-audio`.
#[async_trait]
pub trait MusicProvider: Send + Sync {
    fn id(&self) -> ProviderId;

    /// Opaque session blob (cookies / tokens) for persistence.
    fn export_session(&self) -> Option<String>;
    fn import_session(&self, session: &str);
    fn is_logged_in(&self) -> bool;
    fn logout(&self);

    async fn qr_login_create(&self) -> Result<QrLogin>;
    async fn qr_login_check(&self, key: &str) -> Result<QrStatus>;
    async fn current_user(&self) -> Result<Option<UserProfile>>;

    async fn home(&self) -> Result<Vec<HomeSection>>;
    async fn daily_tracks(&self) -> Result<Vec<Track>>;
    async fn user_playlists(&self, user_id: &str) -> Result<Vec<PlaylistSummary>>;
    async fn playlist(&self, id: &str) -> Result<Playlist>;
    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        offset: u32,
        limit: u32,
    ) -> Result<SearchPage>;
    async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>)>;
    /// An artist and their popular tracks.
    async fn artist(&self, id: &str) -> Result<(ArtistSummary, Vec<Track>)>;
    /// An artist's albums, newest first.
    async fn artist_albums(&self, id: &str) -> Result<Vec<AlbumSummary>>;

    async fn stream(&self, track_id: &str, quality: Quality) -> Result<StreamInfo>;
    /// Qualities this account can actually play for the track (empty when the
    /// track is unavailable, e.g. no copyright).
    async fn track_qualities(&self, track_id: &str) -> Result<Vec<Quality>>;
    async fn lyrics(&self, track_id: &str) -> Result<Lyrics>;

    async fn liked_track_ids(&self, user_id: &str) -> Result<Vec<String>>;
    async fn set_liked(&self, track_id: &str, liked: bool) -> Result<()>;

    /// Subscribe to (collect) someone else's playlist.
    async fn set_playlist_subscribed(&self, playlist_id: &str, subscribed: bool) -> Result<()>;
    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>>;
    async fn set_album_saved(&self, album_id: &str, saved: bool) -> Result<()>;
    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>>;
    async fn set_artist_followed(&self, artist_id: &str, followed: bool) -> Result<()>;

    /// How many people liked ("red-hearted") the track: (count, display text).
    async fn track_like_count(&self, track_id: &str) -> Result<(u64, String)>;
    /// Track comments; `offset == 0` also returns the highlighted ones.
    async fn comments(&self, track_id: &str, offset: u32, limit: u32) -> Result<CommentPage>;
    async fn set_comment_liked(&self, track_id: &str, comment_id: &str, liked: bool) -> Result<()>;
    async fn post_comment(&self, track_id: &str, content: &str) -> Result<Comment>;
}
