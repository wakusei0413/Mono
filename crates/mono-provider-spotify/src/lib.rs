//! Spotify provider.
//!
//! Aligned with Spotify's official clients instead of working around them:
//! - Sign-in is the normal web login; the `sp_*` session cookies are kept.
//! - Metadata (search, library, playlists, albums, artists, likes) comes from
//!   the GraphQL API Spotify's own web/embed players use, authorized with the
//!   token Spotify issues to its embed page for that session.
//! - Audio is never fetched here. [`MusicProvider::stream`] returns
//!   [`PlaybackRoute::Delegated`]; the desktop app plays it in Spotify's
//!   official embed player (full tracks for free accounts too, Spotify's own
//!   DRM, ads and rules).

mod client;
mod parse;
rust_i18n::i18n!("locales", fallback = "en");

use rust_i18n::t;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use mono_core::{
    AlbumSummary, ArtistSummary, BackendKind, Capabilities, Capability, Chart, ChartEntry,
    ChartSummary, DelegatedPlayback, HomeSection, LoginChallenge, LoginMethod, MusicProvider,
    PlaybackRoute, Playlist, PlaylistSummary, ProviderCapabilities, ProviderId, Quality,
    SearchKind, SearchPage, SearchResults, Track, UserProfile, clean_keywords, unsupported,
};
use parking_lot::Mutex;
use serde_json::{Value, json};

use client::Client;
pub use client::SpotifySession;

/// Playlist id of the user's "Liked Songs".
pub const LIKED_ID: &str = "liked";
/// Where users sign in; the session cookies are read once it lands on the web player.
pub const LOGIN_URL: &str =
    "https://accounts.spotify.com/login?continue=https%3A%2F%2Fopen.spotify.com%2F";

const LOGIN_METHODS: &[LoginMethod] = &[LoginMethod::BrowserCookie];

const FEATURES: Capabilities = Capabilities::of(&[
    Capability::Home,
    Capability::Daily,
    Capability::UserPlaylists,
    Capability::LikedTracks,
    Capability::Like,
    Capability::SubscribePlaylist,
    Capability::SavedAlbums,
    Capability::FollowedArtists,
    Capability::Albums,
    Capability::Artists,
    Capability::ArtistAlbums,
    Capability::Charts,
]);

/// Page size for list operations.
const PAGE: u64 = 100;
/// Upper bound for one playlist / library listing.
const MAX_ITEMS: u64 = 5000;
/// Length of the 每日推荐 list merged from the Daily Mixes.
const DAILY_MAX: usize = 100;

/// The Daily Mixes on the home page (Spotify's Chinese UI calls them 每日推荐 N).
/// Matched by name, or by the id prefix Spotify gives every Daily Mix.
fn daily_mix_ids(home: &[HomeSection]) -> Vec<String> {
    let mut ids = Vec::new();
    for sec in home {
        let HomeSection::PlaylistGrid { items, .. } = sec else {
            continue;
        };
        for p in items {
            let named = ["Daily Mix", "每日推荐", "每日精选", "デイリーミックス"]
                .iter()
                .any(|n| p.name.contains(n));
            if (named || p.id.starts_with("37i9dQZF1E3")) && !ids.contains(&p.id) {
                ids.push(p.id.clone());
            }
        }
    }
    ids
}

/// Round-robin over the mixes (so the list isn't one genre after another),
/// without duplicates.
fn interleave(lists: Vec<Vec<Track>>, max: usize) -> Vec<Track> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..longest {
        for l in &lists {
            if out.len() >= max {
                return out;
            }
            if let Some(t) = l.get(i)
                && seen.insert(t.id().to_string())
            {
                out.push(t.clone());
            }
        }
    }
    out
}

pub struct SpotifyProvider {
    api: Client,
    user: Mutex<Option<UserProfile>>,
}

impl Default for SpotifyProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl SpotifyProvider {
    pub fn new() -> Self {
        Self {
            api: Client::new(),
            user: Mutex::new(None),
        }
    }

    /// The session cookies, for signing Spotify's embed player in.
    pub fn web_cookies(&self) -> Vec<(String, String)> {
        let s = self.api.session.lock();
        s.cookies
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Raw GraphQL call, exposed for `examples/`.
    #[doc(hidden)]
    pub async fn raw_query(&self, op: &str, variables: Value) -> Result<Value> {
        self.api.query(op, variables).await
    }

    /// Every library item of one kind (`Playlists` / `Albums` / `Artists`),
    /// as `(uri, data)`.
    async fn library(&self, filter: &str) -> Result<Vec<(String, Value)>> {
        let mut out = Vec::new();
        let features: &[&str] = if filter == "Playlists" {
            &["LIKED_SONGS"]
        } else {
            &[]
        };
        let mut offset = 0;
        loop {
            let data = self
                .api
                .query(
                    "libraryV3",
                    json!({
                        "filters": [filter], "order": null, "textFilter": "",
                        "features": features, "limit": PAGE, "offset": offset,
                        "flatten": true, "expandedFolders": [], "folderUri": null,
                        "includeFoldersWhenFlattening": false,
                    }),
                )
                .await?;
            let lib = &data["me"]["libraryV3"];
            let items = lib["items"].as_array().cloned().unwrap_or_default();
            let n = items.len() as u64;
            for mut i in items {
                let uri = i["item"]["_uri"].as_str().unwrap_or_default().to_string();
                out.push((uri, i["item"]["data"].take()));
            }
            offset += n;
            let total = lib["totalCount"].as_u64().unwrap_or(0);
            if n == 0 || offset >= total || offset >= MAX_ITEMS {
                break;
            }
        }
        Ok(out)
    }

    async fn liked_tracks(&self) -> Result<Vec<Track>> {
        let mut tracks = Vec::new();
        let mut offset = 0;
        loop {
            let data = self
                .api
                .query(
                    "fetchLibraryTracks",
                    json!({ "offset": offset, "limit": PAGE * 2 }),
                )
                .await?;
            let page = &data["me"]["library"]["tracks"];
            let items = page["items"].as_array().cloned().unwrap_or_default();
            let n = items.len() as u64;
            tracks.extend(
                items
                    .iter()
                    .filter_map(|i| parse::track(&i["track"]["data"], i["track"]["_uri"].as_str())),
            );
            offset += n;
            let total = page["totalCount"].as_u64().unwrap_or(0);
            if n == 0 || offset >= total || offset >= MAX_ITEMS {
                break;
            }
        }
        Ok(tracks)
    }

    fn liked_summary(&self, count: u64, cover: Option<String>) -> PlaylistSummary {
        PlaylistSummary {
            id: LIKED_ID.into(),
            name: t!("fallback.liked_playlist").into_owned(),
            cover_url: cover,
            play_count: 0,
            track_count: count,
            creator: self.user.lock().clone(),
            is_liked: true,
        }
    }

    async fn set_in_library(&self, uri: String, saved: bool) -> Result<()> {
        let op = if saved {
            "addToLibrary"
        } else {
            "removeFromLibrary"
        };
        self.api
            .query(op, json!({ "libraryItemUris": [uri] }))
            .await
            .map(|_| ())
    }

    fn sp_t(&self) -> String {
        self.api
            .session
            .lock()
            .cookies
            .get("sp_t")
            .cloned()
            .unwrap_or_default()
    }
}

#[async_trait]
impl MusicProvider for SpotifyProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Spotify
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            requires_login: true,
            login_methods: LOGIN_METHODS,
            features: FEATURES,
        }
    }

    // ---- session

    fn export_session(&self) -> Option<String> {
        let s = self.api.session.lock();
        s.is_valid()
            .then(|| serde_json::to_string(&*s).ok())
            .flatten()
    }

    fn import_session(&self, session: &str) {
        if let Ok(s) = serde_json::from_str::<SpotifySession>(session) {
            *self.api.session.lock() = s;
        }
    }

    fn is_logged_in(&self) -> bool {
        self.api.is_logged_in()
    }

    fn session_health(&self) -> Option<&mono_core::SessionHealth> {
        Some(&self.api.health)
    }

    /// Fetching a token is what notices a dead `sp_dc` (guest token).
    async fn keep_alive(&self) -> Result<()> {
        if !self.is_logged_in() {
            return Ok(());
        }
        self.api.access_token(false).await.map(|_| ())
    }

    fn logout(&self) {
        *self.api.session.lock() = SpotifySession::default();
        *self.user.lock() = None;
    }

    async fn login_start(&self, method: LoginMethod) -> Result<LoginChallenge> {
        if method != LoginMethod::BrowserCookie {
            return unsupported("unsupported.login_method");
        }
        Ok(LoginChallenge::Cookie {
            open_url: LOGIN_URL.into(),
            instructions: t!("login.instructions").into_owned(),
            placeholder: t!("login.placeholder").into_owned(),
        })
    }

    async fn login_complete(&self, challenge: &LoginChallenge, input: &str) -> Result<()> {
        let LoginChallenge::Cookie { .. } = challenge else {
            return unsupported("unsupported.login_method");
        };
        let session = SpotifySession::parse(input)?;
        let prev = std::mem::replace(&mut *self.api.session.lock(), session);
        match self.current_user().await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => {
                *self.api.session.lock() = prev;
                bail!(t!("login.cookie_not_signed_in").into_owned());
            }
            Err(e) => {
                *self.api.session.lock() = prev;
                Err(e)
            }
        }
    }

    async fn current_user(&self) -> Result<Option<UserProfile>> {
        if !self.is_logged_in() {
            return Ok(None);
        }
        let data = self.api.query("profileAttributes", json!({})).await?;
        let user = parse::user(&data["me"]["profile"]);
        *self.user.lock() = user.clone();
        Ok(user)
    }

    // ---- browse

    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        offset: u32,
        limit: u32,
    ) -> Result<SearchPage> {
        let (op, list) = match kind {
            SearchKind::Tracks => ("searchTracks", "tracksV2"),
            SearchKind::Playlists => ("searchPlaylists", "playlists"),
            SearchKind::Albums => ("searchAlbums", "albumsV2"),
            SearchKind::Artists => ("searchArtists", "artists"),
        };
        let data = self
            .api
            .query(
                op,
                json!({
                    "searchTerm": keyword, "offset": offset, "limit": limit,
                    "numberOfTopResults": 20, "includeAudiobooks": false,
                    "includePreReleases": false, "includeAuthors": false,
                }),
            )
            .await?;
        let list = &data["searchV2"][list];
        let items = parse::search_items(list);
        let results = match kind {
            SearchKind::Tracks => {
                SearchResults::Tracks(items.filter_map(|v| parse::track(v, None)).collect())
            }
            SearchKind::Playlists => SearchResults::Playlists(
                items
                    .filter_map(|v| parse::playlist_summary(v, None))
                    .collect(),
            ),
            SearchKind::Albums => SearchResults::Albums(
                items
                    .filter_map(|v| parse::album_summary(v, None))
                    .collect(),
            ),
            SearchKind::Artists => SearchResults::Artists(
                items
                    .filter_map(|v| parse::artist_summary(v, None))
                    .collect(),
            ),
        };
        Ok(SearchPage {
            total: list["totalCount"].as_u64().unwrap_or(0),
            results,
        })
    }

    async fn search_suggestions(&self, keyword: &str) -> Result<Vec<String>> {
        let data = self
            .api
            .query(
                "searchSuggestions",
                json!({
                    "query": keyword, "limit": 10, "numberOfTopResults": 10,
                    "offset": 0, "includeAuthors": false,
                }),
            )
            .await?;
        let items = data["searchV2"]["topResultsV2"]["itemsV2"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Ok(clean_keywords(
            items
                .iter()
                .filter_map(|i| i["item"]["data"]["text"].as_str().map(str::to_string)),
            10,
        ))
    }

    async fn home(&self) -> Result<Vec<HomeSection>> {
        let data = self
            .api
            .query(
                "home",
                json!({
                    "timeZone": "Asia/Shanghai", "sp_t": self.sp_t(), "facet": "",
                    "sectionItemsLimit": 10, "homeEndUserIntegration": "INTEGRATION_WEB_PLAYER",
                }),
            )
            .await?;
        Ok(parse::home(&data))
    }

    async fn charts(&self) -> Result<Vec<ChartSummary>> {
        let daily = || Some(t!("charts.daily").into_owned());
        let weekly = || Some(t!("charts.weekly").into_owned());
        Ok(vec![
            ChartSummary {
                id: "37i9dQZEVXbMDoHDwVN2tF".into(),
                name: t!("charts.top_global").into_owned(),
                cover_url: None,
                update_hint: daily(),
                play_count: 0,
            },
            ChartSummary {
                id: "37i9dQZEVXbNG2KDcFcKOF".into(),
                name: t!("charts.top_songs_global").into_owned(),
                cover_url: None,
                update_hint: weekly(),
                play_count: 0,
            },
            ChartSummary {
                id: "37i9dQZF1DXcBWIGoYBM5M".into(),
                name: t!("charts.todays_top_hits").into_owned(),
                cover_url: None,
                update_hint: weekly(),
                play_count: 0,
            },
            ChartSummary {
                id: "37i9dQZEVXbLRQDuF5jeBp".into(),
                name: t!("charts.top_usa").into_owned(),
                cover_url: None,
                update_hint: daily(),
                play_count: 0,
            },
            ChartSummary {
                id: "37i9dQZEVXbKXQ4mDTEBXq".into(),
                name: t!("charts.top_japan").into_owned(),
                cover_url: None,
                update_hint: daily(),
                play_count: 0,
            },
            ChartSummary {
                id: "37i9dQZEVXbMnZEatlMSiu".into(),
                name: t!("charts.top_taiwan").into_owned(),
                cover_url: None,
                update_hint: daily(),
                play_count: 0,
            },
            ChartSummary {
                id: "37i9dQZEVXbLwpL8TjsxOG".into(),
                name: t!("charts.top_hong_kong").into_owned(),
                cover_url: None,
                update_hint: daily(),
                play_count: 0,
            },
        ])
    }

    async fn chart(&self, id: &str) -> Result<Chart> {
        let pl = self.playlist(id).await?;
        let update_hint = match id {
            "37i9dQZEVXbNG2KDcFcKOF" | "37i9dQZF1DXcBWIGoYBM5M" => {
                Some(t!("charts.weekly").into_owned())
            }
            _ => Some(t!("charts.daily").into_owned()),
        };
        let summary = ChartSummary {
            id: pl.summary.id,
            name: pl.summary.name,
            cover_url: pl.summary.cover_url,
            update_hint,
            play_count: pl.summary.play_count,
        };
        let entries = pl
            .tracks
            .into_iter()
            .enumerate()
            .map(|(i, track)| ChartEntry {
                rank: (i + 1) as u32,
                trend: None,
                track,
            })
            .collect();
        Ok(Chart {
            summary,
            description: pl.description,
            entries,
        })
    }

    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        let ids = daily_mix_ids(&self.home().await?);
        if ids.is_empty() {
            bail!(t!("error.daily_empty").into_owned());
        }
        let lists = futures::future::join_all(ids.iter().map(|id| self.playlist(id))).await;
        let lists: Vec<Vec<Track>> = lists
            .into_iter()
            .filter_map(|r| r.map_err(|e| log::warn!("daily mix: {e:#}")).ok())
            .map(|p| p.tracks)
            .collect();
        if lists.is_empty() {
            bail!(t!("error.daily_failed").into_owned());
        }
        Ok(interleave(lists, DAILY_MAX))
    }

    async fn user_playlists(&self, _user_id: &str) -> Result<Vec<PlaylistSummary>> {
        if !self.is_logged_in() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for (uri, data) in self.library("Playlists").await? {
            if uri == "spotify:collection:tracks" {
                out.insert(
                    0,
                    self.liked_summary(
                        data["count"].as_u64().unwrap_or(0),
                        parse::image(&data["image"]),
                    ),
                );
            } else if let Some(p) = parse::playlist_summary(&data, Some(&uri)) {
                out.push(p);
            }
        }
        Ok(out)
    }

    async fn playlist(&self, id: &str) -> Result<Playlist> {
        if id == LIKED_ID {
            let tracks = self.liked_tracks().await?;
            let cover = tracks.first().and_then(|t| t.album.cover_url.clone());
            return Ok(Playlist {
                summary: self.liked_summary(tracks.len() as u64, cover),
                description: None,
                tracks,
            });
        }
        let uri = format!("spotify:playlist:{id}");
        let mut tracks = Vec::new();
        let mut head: Option<(PlaylistSummary, Option<String>)> = None;
        let mut offset = 0;
        loop {
            let data = self
                .api
                .query(
                    "fetchPlaylist",
                    json!({ "uri": uri, "offset": offset, "limit": PAGE, "enableWatchFeedEntrypoint": false }),
                )
                .await?;
            let pl = &data["playlistV2"];
            if pl["__typename"].as_str() != Some("Playlist") {
                bail!(t!("error.playlist_forbidden").into_owned());
            }
            if head.is_none() {
                let summary = parse::playlist_summary(pl, Some(&uri))
                    .ok_or_else(|| anyhow!(t!("error.playlist_invalid").into_owned()))?;
                let desc = pl["description"]
                    .as_str()
                    .map(parse::plain_text)
                    .filter(|d| !d.is_empty());
                head = Some((summary, desc));
            }
            let items = pl["content"]["items"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let n = items.len() as u64;
            tracks.extend(
                items
                    .iter()
                    .filter_map(|i| parse::track(&i["itemV2"]["data"], None)),
            );
            offset += n;
            let total = pl["content"]["totalCount"].as_u64().unwrap_or(0);
            if n == 0 || offset >= total || offset >= MAX_ITEMS {
                break;
            }
        }
        let (summary, description) =
            head.ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;
        Ok(Playlist {
            summary,
            description,
            tracks,
        })
    }

    async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        let uri = format!("spotify:album:{id}");
        let mut tracks = Vec::new();
        let mut summary: Option<AlbumSummary> = None;
        let mut offset = 0;
        loop {
            let data = self
                .api
                .query(
                    "getAlbum",
                    json!({ "uri": uri, "locale": "", "offset": offset, "limit": PAGE / 2 }),
                )
                .await?;
            let al = &data["albumUnion"];
            if al["__typename"].as_str() != Some("Album") {
                bail!(t!("error.album_missing").into_owned());
            }
            let total = al["tracksV2"]["totalCount"].as_u64().unwrap_or(0);
            if summary.is_none() {
                let mut s = parse::album_summary(al, Some(&uri))
                    .ok_or_else(|| anyhow!(t!("error.album_invalid").into_owned()))?;
                s.track_count = total;
                summary = Some(s);
            }
            let s = summary.as_ref().expect("set above");
            let items = al["tracksV2"]["items"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let n = items.len() as u64;
            for i in &items {
                if let Some(mut t) = parse::track(&i["track"], None) {
                    t.album.id = s.id.clone();
                    t.album.name = s.name.clone();
                    t.album.cover_url = s.cover_url.clone();
                    tracks.push(t);
                }
            }
            offset += n;
            if n == 0 || offset >= total || offset >= MAX_ITEMS {
                break;
            }
        }
        Ok((
            summary.ok_or_else(|| anyhow!(t!("error.album_missing").into_owned()))?,
            tracks,
        ))
    }

    async fn artist(&self, id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        let uri = format!("spotify:artist:{id}");
        let data = self
            .api
            .query(
                "queryArtistOverview",
                json!({ "uri": uri, "locale": "", "includePrerelease": false }),
            )
            .await?;
        let a = &data["artistUnion"];
        if a["__typename"].as_str() != Some("Artist") {
            bail!(t!("error.artist_missing").into_owned());
        }
        let mut summary = parse::artist_summary(a, Some(&uri))
            .ok_or_else(|| anyhow!(t!("error.artist_invalid").into_owned()))?;
        // Same scope as `artist_albums` (albums, singles and compilations).
        summary.album_count = ["albums", "singles", "compilations"]
            .iter()
            .filter_map(|k| a["discography"][*k]["totalCount"].as_u64())
            .sum();
        summary.description = a["profile"]["biography"]["text"]
            .as_str()
            .map(parse::plain_text)
            .filter(|d| !d.is_empty());
        let tracks = a["discography"]["topTracks"]["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| parse::track(&i["track"], None))
            .collect();
        Ok((summary, tracks))
    }

    async fn artist_albums(&self, id: &str) -> Result<Vec<AlbumSummary>> {
        let uri = format!("spotify:artist:{id}");
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            let data = self
                .api
                .query(
                    "queryArtistDiscographyAll",
                    json!({ "uri": uri, "offset": offset, "limit": PAGE / 2, "order": "DATE_DESC" }),
                )
                .await?;
            let all = &data["artistUnion"]["discography"]["all"];
            let items = all["items"].as_array().cloned().unwrap_or_default();
            let n = items.len() as u64;
            for group in &items {
                out.extend(
                    group["releases"]["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|r| parse::album_summary(r, None)),
                );
            }
            offset += n;
            let total = all["totalCount"].as_u64().unwrap_or(0);
            if n == 0 || offset >= total || offset >= MAX_ITEMS {
                break;
            }
        }
        Ok(out)
    }

    // ---- playback

    async fn stream(&self, track_id: &str, _quality: Quality) -> Result<PlaybackRoute> {
        if !self.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        Ok(PlaybackRoute::Delegated(DelegatedPlayback {
            backend: BackendKind::Spotify,
            uri: format!("spotify:track:{track_id}"),
        }))
    }

    // ---- library

    async fn liked_track_ids(&self, _user_id: &str) -> Result<Vec<String>> {
        if !self.is_logged_in() {
            return Ok(Vec::new());
        }
        Ok(self
            .liked_tracks()
            .await?
            .into_iter()
            .map(|t| t.key.id)
            .collect())
    }

    async fn set_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        self.set_in_library(format!("spotify:track:{track_id}"), liked)
            .await
    }

    async fn set_playlist_subscribed(&self, playlist_id: &str, subscribed: bool) -> Result<()> {
        self.set_in_library(format!("spotify:playlist:{playlist_id}"), subscribed)
            .await
    }

    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        if !self.is_logged_in() {
            return Ok(Vec::new());
        }
        Ok(self
            .library("Albums")
            .await?
            .iter()
            .filter_map(|(uri, d)| parse::album_summary(d, Some(uri)))
            .collect())
    }

    async fn set_album_saved(&self, album_id: &str, saved: bool) -> Result<()> {
        self.set_in_library(format!("spotify:album:{album_id}"), saved)
            .await
    }

    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        if !self.is_logged_in() {
            return Ok(Vec::new());
        }
        Ok(self
            .library("Artists")
            .await?
            .iter()
            .filter_map(|(uri, d)| parse::artist_summary(d, Some(uri)))
            .collect())
    }

    async fn set_artist_followed(&self, artist_id: &str, followed: bool) -> Result<()> {
        self.set_in_library(format!("spotify:artist:{artist_id}"), followed)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pl(id: &str, name: &str) -> PlaylistSummary {
        PlaylistSummary {
            id: id.into(),
            name: name.into(),
            cover_url: None,
            play_count: 0,
            track_count: 50,
            creator: None,
            is_liked: false,
        }
    }

    fn tr(id: &str) -> Track {
        parse::track(&json!({ "name": id }), Some(&format!("spotify:track:{id}"))).unwrap()
    }

    #[test]
    fn finds_daily_mixes() {
        let home = vec![
            HomeSection::PlaylistGrid {
                title: "为你打造".into(),
                items: vec![
                    pl("37i9dQZF1E38IzdBtFlZQL", "每日推荐 1"),
                    pl("37i9dQZEVXcCjzH0ksLcNy", "每周新发现"),
                    pl("x2", "Daily Mix 2"),
                ],
            },
            HomeSection::PlaylistGrid {
                title: "电台".into(),
                items: vec![
                    pl("37i9dQZF1E4yzFnXfVWcEx", "万能青年旅店 电台"),
                    pl("37i9dQZF1E35nDWuV93Q2q", "Mix"),
                    pl("37i9dQZF1E38IzdBtFlZQL", "每日推荐 1"),
                ],
            },
        ];
        assert_eq!(
            daily_mix_ids(&home),
            ["37i9dQZF1E38IzdBtFlZQL", "x2", "37i9dQZF1E35nDWuV93Q2q"]
        );
    }

    #[test]
    fn interleaves_without_duplicates() {
        let a = vec![tr("a1"), tr("a2"), tr("s")];
        let b = vec![tr("b1"), tr("s")];
        let ids: Vec<String> = interleave(vec![a.clone(), b.clone()], 10)
            .iter()
            .map(|t| t.id().to_string())
            .collect();
        assert_eq!(ids, ["a1", "b1", "a2", "s"]);
        assert_eq!(interleave(vec![a, b], 3).len(), 3);
    }
}
