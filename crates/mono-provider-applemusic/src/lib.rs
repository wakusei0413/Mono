//! Apple Music provider for Mono (pure Rust, zero WebView, compliant MusicKit API).
//!
//! - Sign-in: MusicKit Web Developer Token (auto-extracted & cached from
//!   `music.apple.com`) + user's `media-user-token` (`LoginMethod::BrowserCookie`).
//! - Data: Full MusicKit JSON:API coverage aligned with Cider — search, hints,
//!   home recommendations, daily mixes, personal/seed radio stations, charts,
//!   library playlists/albums/artists, favorite songs, album/artist pages,
//!   playlist & library writes, and TTML word/syllable-synced lyrics.
//! - Playback (compliant, no WebView): returns the official 30-second AAC
//!   preview (`trial: true`) when available so Mono's `play_substitute`
//!   automatically plays the full-length lossless track from another signed-in
//!   platform through `mono-audio` (with Gapless, Crossfade, EQ, WASAPI/ASIO),
//!   falling back to the official preview only when no substitute exists.

mod client;
mod parse;
rust_i18n::i18n!("locales", fallback = "en");

/// The platform's key and its `plugin.json`.
pub const ID: mono_core::ProviderId = mono_core::ProviderId::from_static("applemusic");
pub const MANIFEST: &str = include_str!("../plugin.json");
mono_plugin::export_provider!(AppleMusicProvider::new(), "../plugin.json");

use std::collections::{HashMap, HashSet};

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use futures::future::join_all;
use mono_core::{
    AlbumSummary, ArtistSummary, Capabilities, Capability, Chart, ChartEntry, ChartSummary,
    HomeSection, LoginChallenge, LoginMethod, Lyrics, MusicProvider, PlaybackRoute, Playlist,
    PlaylistSummary, ProviderCapabilities, ProviderId, Quality, SearchKind, SearchPage,
    SearchResults, SessionHealth, StreamSource, Track, UserProfile, clean_keywords, unsupported,
};
use parking_lot::Mutex;
use rust_i18n::t;
use serde_json::{Value, json};

pub use client::AppleMusicSession;
use client::{Client, is_subscription_required};

/// Playlist id for the user's Favorite Songs ("喜爱歌曲").
pub const LIKED_ID: &str = "liked";
/// Web URL opened in the system browser for signing in.
pub const LOGIN_URL: &str = "https://music.apple.com/";
/// Special chart id for the storefront's real-time Top Songs chart.
const TOP_SONGS_CHART_ID: &str = "chart:most-played";

const LOGIN_METHODS: &[LoginMethod] = &[LoginMethod::BrowserCookie];

const FEATURES: Capabilities = Capabilities::of(&[
    Capability::Home,
    Capability::Daily,
    Capability::Radio,
    Capability::Charts,
    Capability::UserPlaylists,
    Capability::LikedTracks,
    Capability::Like,
    Capability::SubscribePlaylist,
    Capability::PlaylistWrite,
    Capability::SavedAlbums,
    Capability::FollowedArtists,
    Capability::Albums,
    Capability::Artists,
    Capability::ArtistAlbums,
    Capability::Lyrics,
]);

const MAX_ITEMS: usize = 2000;
const DAILY_MAX: usize = 100;
const MAX_PREVIEW_CACHE: usize = 2048;

pub struct AppleMusicProvider {
    api: Client,
    user: Mutex<Option<UserProfile>>,
    /// Cached library playlist ID of Apple Music's built-in Favorite Songs playlist (`p.*`).
    favorites_playlist_id: Mutex<Option<String>>,
    /// Small in-memory cache of official 30s AAC preview URLs keyed by catalog track id.
    previews: Mutex<HashMap<String, String>>,
}

impl Default for AppleMusicProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppleMusicProvider {
    pub fn new() -> Self {
        Self {
            api: Client::new(),
            user: Mutex::new(None),
            favorites_playlist_id: Mutex::new(None),
            previews: Mutex::new(HashMap::new()),
        }
    }

    /// Whether the current signed-in session was verified as having an active
    /// Apple Music subscription.
    pub fn has_subscription(&self) -> bool {
        self.api.snapshot().has_subscription
    }

    fn cache_preview(&self, track_id: &str, preview_url: Option<String>) {
        let Some(url) = preview_url else { return };
        let mut cache = self.previews.lock();
        if cache.len() >= MAX_PREVIEW_CACHE && !cache.contains_key(track_id) {
            cache.clear();
        }
        cache.insert(track_id.to_string(), url);
    }

    fn parse_and_cache_track(&self, item: &Value) -> Option<Track> {
        let track = parse::parse_track(item)?;
        self.cache_preview(track.id(), parse::song_preview_url(item));
        Some(track)
    }

    fn parse_and_cache_tracks(&self, items: &[Value]) -> Vec<Track> {
        items
            .iter()
            .filter_map(|v| self.parse_and_cache_track(v))
            .collect()
    }

    /// Resolve a library song ID (`i.*`) to its catalog ID if possible.
    async fn resolve_song_catalog_id(&self, track_id: &str) -> String {
        if !track_id.starts_with("i.") {
            return track_id.to_string();
        }
        if let Ok(resp) = self
            .api
            .api_get(
                &format!("/v1/me/library/songs/{track_id}"),
                &[("include", "catalog".into())],
                true,
            )
            .await
            && let Some(item) = resp.pointer("/data/0")
            && let Some(cid) = parse::song_catalog_id(item)
        {
            return cid;
        }
        track_id.to_string()
    }

    /// Resolve a library artist ID (`r.*`) to its catalog ID if possible.
    async fn resolve_artist_catalog_id(&self, artist_id: &str) -> String {
        if !artist_id.starts_with("r.") {
            return artist_id.to_string();
        }
        if let Ok(resp) = self
            .api
            .api_get(
                &format!("/v1/me/library/artists/{artist_id}"),
                &[("include", "catalog".into())],
                true,
            )
            .await
            && let Some(cid) = resp
                .pointer("/data/0/relationships/catalog/data/0/id")
                .and_then(Value::as_str)
        {
            return cid.to_string();
        }
        artist_id.to_string()
    }

    /// Fetch the user's Favorite Songs tracks (from the system Favorites
    /// playlist when present, otherwise from library songs marked `inFavorites`).
    async fn fetch_favorite_tracks(&self) -> Result<Vec<Track>> {
        let mut fav_pl_id = self.favorites_playlist_id.lock().clone();
        if fav_pl_id.is_none() {
            let _ = self.user_playlists("").await;
            fav_pl_id = self.favorites_playlist_id.lock().clone();
        }

        if let Some(pl_id) = fav_pl_id {
            let items = self
                .api
                .paginate(
                    &format!("/v1/me/library/playlists/{pl_id}/tracks"),
                    &[
                        ("limit", "100".into()),
                        ("include", "catalog".into()),
                        ("include[songs]", "artists,albums".into()),
                    ],
                    true,
                    MAX_ITEMS,
                )
                .await?;
            return Ok(self.parse_and_cache_tracks(&items));
        }

        // Fallback: scan library songs with `extend=inFavorites`.
        let items = self
            .api
            .paginate(
                "/v1/me/library/songs",
                &[
                    ("limit", "100".into()),
                    ("include", "catalog".into()),
                    ("extend", "inFavorites".into()),
                ],
                true,
                MAX_ITEMS,
            )
            .await?;

        let mut favorites = Vec::new();
        for item in &items {
            let in_fav = item
                .pointer("/attributes/inFavorites")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if in_fav && let Some(t) = self.parse_and_cache_track(item) {
                favorites.push(t);
            }
        }
        Ok(favorites)
    }

    /// Fetch tracks of a catalog or library playlist, following pagination.
    async fn fetch_playlist_tracks(&self, path: &str, auth: bool) -> Result<Vec<Track>> {
        let items = self
            .api
            .paginate(
                path,
                &[
                    ("limit", "100".into()),
                    ("include", "catalog".into()),
                    ("include[songs]", "artists,albums".into()),
                ],
                auth,
                MAX_ITEMS,
            )
            .await?;
        Ok(self.parse_and_cache_tracks(&items))
    }

    async fn fetch_personal_station_tracks(&self) -> Result<Vec<Track>> {
        // 1. Look for a personal non-live station (`ra.*`) in recommendations or recent radio stations.
        let mut station_id: Option<String> = None;
        if let Ok(rec) = self
            .api
            .api_get("/v1/me/recommendations", &[("limit", "20".into())], true)
            .await
        {
            station_id = find_personal_station_id(&rec);
        }
        if station_id.is_none()
            && let Ok(recent) = self
                .api
                .api_get(
                    "/v1/me/recent/radio-stations",
                    &[("limit", "10".into())],
                    true,
                )
                .await
            && let Some(arr) = recent.get("data").and_then(Value::as_array)
        {
            station_id = arr.iter().find_map(|s| {
                let is_live = s
                    .pointer("/attributes/isLive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                (!is_live)
                    .then(|| s.get("id").and_then(Value::as_str).map(str::to_string))
                    .flatten()
            });
        }

        if let Some(sid) = station_id
            && let Ok(tracks) = self.next_station_tracks(&sid).await
            && !tracks.is_empty()
        {
            return Ok(tracks);
        }

        // 2. Fallback: seed a station from the most recently played track.
        if let Ok(recent) = self
            .api
            .api_get(
                "/v1/me/recent/played/tracks",
                &[("limit", "5".into())],
                true,
            )
            .await
            && let Some(first) = recent.pointer("/data/0")
            && let Some(cid) = parse::song_catalog_id(first)
            && let Ok(tracks) = self.fetch_seed_station_tracks(&cid).await
            && !tracks.is_empty()
        {
            return Ok(tracks);
        }

        // 3. Last resort: personalized daily mixes.
        self.daily_tracks().await
    }

    async fn fetch_seed_station_tracks(&self, track_id: &str) -> Result<Vec<Track>> {
        let sf = self.api.storefront().await;
        let cid = self.resolve_song_catalog_id(track_id).await;

        if self.api.is_logged_in()
            && let Ok(resp) = self
                .api
                .api_get(&format!("/v1/catalog/{sf}/songs/{cid}/station"), &[], true)
                .await
            && let Some(sid) = resp.pointer("/data/0/id").and_then(Value::as_str)
            && let Ok(tracks) = self.next_station_tracks(sid).await
            && !tracks.is_empty()
        {
            return Ok(tracks);
        }

        // Anonymous / fallback: similar tracks from the seed song's artist.
        let song = self
            .api
            .api_get(
                &format!("/v1/catalog/{sf}/songs/{cid}"),
                &[("include", "artists".into())],
                false,
            )
            .await?;
        if let Some(artist_id) = song
            .pointer("/data/0/relationships/artists/data/0/id")
            .and_then(Value::as_str)
        {
            let (_, top) = self.artist(artist_id).await?;
            let filtered: Vec<Track> = top.into_iter().filter(|t| t.id() != cid).collect();
            if !filtered.is_empty() {
                return Ok(filtered);
            }
        }
        Ok(Vec::new())
    }

    async fn next_station_tracks(&self, station_id: &str) -> Result<Vec<Track>> {
        let resp = self
            .api
            .api_post(
                &format!("/v1/me/stations/next-tracks/{station_id}"),
                &[
                    ("limit", "15".into()),
                    ("include[songs]", "artists,albums".into()),
                ],
                None,
                true,
            )
            .await?;
        let items = resp
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(self.parse_and_cache_tracks(&items))
    }
}

#[async_trait]
impl MusicProvider for AppleMusicProvider {
    fn id(&self) -> ProviderId {
        crate::ID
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
        self.api.export_session()
    }

    fn import_session(&self, session: &str) {
        self.api.import_session(session);
        let snap = self.api.snapshot();
        if let (Some(id), Some(name)) = (snap.user_id, snap.user_name) {
            *self.user.lock() = Some(UserProfile {
                id,
                nickname: name,
                avatar_url: snap.user_avatar,
            });
        }
    }

    fn is_logged_in(&self) -> bool {
        self.api.is_logged_in()
    }

    fn logout(&self) {
        self.api.logout();
        *self.user.lock() = None;
        *self.favorites_playlist_id.lock() = None;
    }

    fn session_health(&self) -> Option<&SessionHealth> {
        Some(self.api.health())
    }

    async fn keep_alive(&self) -> Result<()> {
        if !self.api.is_logged_in() {
            return Ok(());
        }
        // Refresh Developer Token if close to expiry and check user token validity.
        self.api.fetch_user_storefront().await?;
        Ok(())
    }

    // ---- login

    async fn login_start(&self, _method: LoginMethod) -> Result<LoginChallenge> {
        Ok(LoginChallenge::Cookie {
            open_url: LOGIN_URL.to_string(),
            instructions: t!("login.instructions").into_owned(),
            placeholder: t!("login.placeholder").into_owned(),
        })
    }

    async fn login_complete(&self, _challenge: &LoginChallenge, input: &str) -> Result<()> {
        self.api.set_credentials(input)?;
        match self.current_user().await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => {
                self.logout();
                bail!(t!("client.expired").into_owned());
            }
            Err(e) => {
                self.logout();
                Err(e)
            }
        }
    }

    async fn current_user(&self) -> Result<Option<UserProfile>> {
        if !self.api.is_logged_in() {
            return Ok(None);
        }

        // Verify the media-user-token and discover the account's storefront.
        let sf = self.api.fetch_user_storefront().await?;
        let snap = self.api.snapshot();

        // Check Apple Music subscription status via MusicKit's account endpoint.
        let mut active_sub = snap.has_subscription;
        if let Ok(acct) = self
            .api
            .api_get("/v1/me/account", &[("meta", "subscription".into())], true)
            .await
            && let Some(active) = acct
                .pointer("/meta/subscription/active")
                .and_then(Value::as_bool)
        {
            active_sub = active;
        }

        // Optional Apple Music social profile (display name, handle, avatar).
        let mut nickname: Option<String> = None;
        let mut avatar_url: Option<String> = None;
        let mut user_id: Option<String> = None;
        if let Ok(profile) = self.api.api_get("/v1/me/social/profile", &[], true).await
            && let Some(p) = profile.pointer("/data/0")
        {
            user_id = p.get("id").and_then(Value::as_str).map(str::to_string);
            nickname = p
                .pointer("/attributes/name")
                .or_else(|| p.pointer("/attributes/handle"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            avatar_url = parse::artwork_url(p.pointer("/attributes/artwork"), 300);
        }

        let sf_label = snap
            .storefront_name
            .clone()
            .unwrap_or_else(|| sf.to_uppercase());
        let final_name = nickname.unwrap_or_else(|| {
            if active_sub {
                t!("fallback.user_default", storefront = sf_label).into_owned()
            } else {
                t!("fallback.user_unsubscribed", storefront = sf_label).into_owned()
            }
        });
        let final_id = user_id.unwrap_or_else(|| format!("am-{sf}"));

        self.api.update_session(|s| {
            s.has_subscription = active_sub;
            s.user_id = Some(final_id.clone());
            s.user_name = Some(final_name.clone());
            s.user_avatar = avatar_url.clone();
        });

        let user = UserProfile {
            id: final_id,
            nickname: final_name,
            avatar_url,
        };
        *self.user.lock() = Some(user.clone());
        Ok(Some(user))
    }

    // ---- search & discovery

    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        offset: u32,
        limit: u32,
    ) -> Result<SearchPage> {
        let kw = keyword.trim();
        if kw.is_empty() {
            return Ok(SearchPage {
                total: 0,
                results: SearchResults::empty(kind),
            });
        }
        let sf = self.api.storefront().await;
        let api_type = match kind {
            SearchKind::Tracks => "songs",
            SearchKind::Playlists => "playlists",
            SearchKind::Albums => "albums",
            SearchKind::Artists => "artists",
        };
        // Apple Music catalog search caps `limit` at 25 per page.
        let page_limit = limit.clamp(1, 25);
        let mut query = vec![
            ("term", kw.to_string()),
            ("types", api_type.to_string()),
            ("limit", page_limit.to_string()),
            ("offset", offset.to_string()),
        ];
        if kind == SearchKind::Tracks {
            query.push(("include[songs]", "artists,albums".to_string()));
        }

        let resp = self
            .api
            .api_get(&format!("/v1/catalog/{sf}/search"), &query, false)
            .await?;
        let bucket = resp.pointer(&format!("/results/{api_type}"));
        let items = bucket
            .and_then(|b| b.get("data"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let has_next = bucket
            .and_then(|b| b.get("next"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());

        let results = match kind {
            SearchKind::Tracks => SearchResults::Tracks(self.parse_and_cache_tracks(&items)),
            SearchKind::Playlists => SearchResults::Playlists(
                items
                    .iter()
                    .filter_map(parse::parse_playlist_summary)
                    .collect(),
            ),
            SearchKind::Albums => SearchResults::Albums(
                items
                    .iter()
                    .filter_map(parse::parse_album_summary)
                    .collect(),
            ),
            SearchKind::Artists => SearchResults::Artists(
                items
                    .iter()
                    .filter_map(parse::parse_artist_summary)
                    .collect(),
            ),
        };
        let count = match &results {
            SearchResults::Tracks(v) => v.len(),
            SearchResults::Playlists(v) => v.len(),
            SearchResults::Albums(v) => v.len(),
            SearchResults::Artists(v) => v.len(),
        };
        let total = if has_next {
            (offset as u64) + (count as u64) + (page_limit as u64)
        } else {
            (offset as u64) + (count as u64)
        };
        Ok(SearchPage { total, results })
    }

    async fn search_suggestions(&self, keyword: &str) -> Result<Vec<String>> {
        let kw = keyword.trim();
        if kw.is_empty() {
            return Ok(Vec::new());
        }
        let sf = self.api.storefront().await;
        let resp = self
            .api
            .api_get(
                &format!("/v1/catalog/{sf}/search/hints"),
                &[("term", kw.to_string()), ("limit", "10".into())],
                false,
            )
            .await?;
        let terms = resp
            .pointer("/results/terms")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        Ok(clean_keywords(terms, 10))
    }

    async fn hot_searches(&self) -> Result<Vec<String>> {
        let sf = self.api.storefront().await;
        let resp = self
            .api
            .api_get(
                &format!("/v1/catalog/{sf}/charts"),
                &[("types", "songs".into()), ("limit", "10".into())],
                false,
            )
            .await?;
        let mut names = Vec::new();
        if let Some(items) = resp
            .pointer("/results/songs/0/data")
            .and_then(Value::as_array)
        {
            for item in items {
                if let Some(name) = item.pointer("/attributes/name").and_then(Value::as_str) {
                    names.push(name.to_string());
                }
            }
        }
        Ok(clean_keywords(names, 10))
    }

    async fn home(&self) -> Result<Vec<HomeSection>> {
        let mut sections = vec![HomeSection::DailyHero {
            title: t!("fallback.daily_title").into_owned(),
            subtitle: t!("fallback.daily_subtitle").into_owned(),
        }];

        if self.api.is_logged_in()
            && let Ok(rec) = self
                .api
                .api_get("/v1/me/recommendations", &[("limit", "25".into())], true)
                .await
        {
            sections.extend(parse::parse_recommendations_home(&rec));
        }

        // Always include storefront editorial chart playlists + top songs if recommendations were sparse.
        if sections.len() <= 2 {
            let sf = self.api.storefront().await;
            if let Ok(charts) = self
                .api
                .api_get(
                    &format!("/v1/catalog/{sf}/charts"),
                    &[
                        ("types", "songs,playlists".into()),
                        ("with", "dailyGlobalTopCharts".into()),
                        ("include[songs]", "artists,albums".into()),
                        ("limit", "12".into()),
                    ],
                    false,
                )
                .await
            {
                if let Some(song_group) = charts.pointer("/results/songs/0") {
                    let title = song_group
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| t!("charts.top_songs").into_owned());
                    let items = song_group
                        .get("data")
                        .and_then(Value::as_array)
                        .map(|arr| self.parse_and_cache_tracks(arr))
                        .unwrap_or_default();
                    if !items.is_empty() {
                        sections.push(HomeSection::TrackGrid { title, items });
                    }
                }
                for key in ["dailyGlobalTopCharts", "playlists"] {
                    if let Some(groups) = charts
                        .pointer(&format!("/results/{key}"))
                        .and_then(Value::as_array)
                    {
                        for group in groups {
                            let title = group
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let items: Vec<PlaylistSummary> = group
                                .get("data")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                                .filter_map(parse::parse_playlist_summary)
                                .collect();
                            if !title.is_empty() && !items.is_empty() {
                                sections.push(HomeSection::PlaylistGrid { title, items });
                            }
                        }
                    }
                }
            }
        }

        Ok(sections)
    }

    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        if !self.api.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        match self
            .api
            .api_get("/v1/me/recommendations", &[("limit", "25".into())], true)
            .await
        {
            Ok(rec) => {
                let mix_ids = collect_recommendation_playlist_ids(&rec);
                if !mix_ids.is_empty() {
                    let futs = mix_ids
                        .into_iter()
                        .take(5)
                        .map(|id| async move { self.playlist(&id).await.map(|p| p.tracks) });
                    let lists: Vec<Vec<Track>> = join_all(futs)
                        .await
                        .into_iter()
                        .filter_map(Result::ok)
                        .filter(|v| !v.is_empty())
                        .collect();
                    let merged = interleave(lists, DAILY_MAX);
                    if !merged.is_empty() {
                        return Ok(merged);
                    }
                }
            }
            Err(e) if is_subscription_required(&e) => {
                log::info!(
                    "applemusic: recommendations require subscription; falling back to storefront top songs"
                );
            }
            Err(e) => return Err(e),
        }

        // Fallback to recently played tracks if Made For You mixes aren't populated yet.
        if let Ok(recent) = self
            .api
            .api_get(
                "/v1/me/recent/played/tracks",
                &[("limit", "30".into())],
                true,
            )
            .await
            && let Some(items) = recent.get("data").and_then(Value::as_array)
        {
            let tracks = self.parse_and_cache_tracks(items);
            if !tracks.is_empty() {
                return Ok(tracks);
            }
        }

        // Graceful fallback for unsubscribed / new accounts: storefront real-time Top Songs.
        if let Ok(top) = self.chart(TOP_SONGS_CHART_ID).await {
            let tracks: Vec<Track> = top.entries.into_iter().take(30).map(|e| e.track).collect();
            if !tracks.is_empty() {
                return Ok(tracks);
            }
        }

        bail!(t!("error.daily_empty").into_owned())
    }

    async fn radio(&self, seed: Option<&str>) -> Result<Vec<Track>> {
        match seed {
            None => self.fetch_personal_station_tracks().await,
            Some(id) => self.fetch_seed_station_tracks(id).await,
        }
    }

    async fn charts(&self) -> Result<Vec<ChartSummary>> {
        let sf = self.api.storefront().await;
        let resp = self
            .api
            .api_get(
                &format!("/v1/catalog/{sf}/charts"),
                &[
                    ("types", "songs,playlists".into()),
                    ("with", "dailyGlobalTopCharts,cityCharts".into()),
                    ("limit", "20".into()),
                ],
                false,
            )
            .await?;

        let daily_hint = t!("charts.daily").into_owned();
        let mut out = Vec::new();
        let mut seen = HashSet::new();

        // 1. Storefront real-time Top Songs chart.
        if let Some(songs_chart) = resp.pointer("/results/songs/0") {
            let name = songs_chart
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| t!("charts.top_songs").into_owned());
            let cover = parse::artwork_url(songs_chart.pointer("/data/0/attributes/artwork"), 600);
            seen.insert(TOP_SONGS_CHART_ID.to_string());
            out.push(ChartSummary {
                id: TOP_SONGS_CHART_ID.to_string(),
                name,
                cover_url: cover,
                update_hint: Some(daily_hint.clone()),
                play_count: 0,
            });
        }

        // 2. Daily Global / Country Top 100 playlists, then City Top 25 charts.
        for key in ["dailyGlobalTopCharts", "cityCharts"] {
            if let Some(groups) = resp
                .pointer(&format!("/results/{key}"))
                .and_then(Value::as_array)
            {
                for group in groups {
                    if let Some(items) = group.get("data").and_then(Value::as_array) {
                        for item in items {
                            if let Some(c) = parse::parse_chart_playlist(item, &daily_hint)
                                && seen.insert(c.id.clone())
                            {
                                out.push(c);
                            }
                        }
                    }
                }
            }
        }

        Ok(out)
    }

    async fn chart(&self, id: &str) -> Result<Chart> {
        let sf = self.api.storefront().await;
        let daily_hint = t!("charts.daily").into_owned();

        if id == TOP_SONGS_CHART_ID {
            let resp = self
                .api
                .api_get(
                    &format!("/v1/catalog/{sf}/charts"),
                    &[
                        ("types", "songs".into()),
                        ("chart", "most-played".into()),
                        ("limit", "100".into()),
                        ("include[songs]", "artists,albums".into()),
                    ],
                    false,
                )
                .await?;
            let group = resp
                .pointer("/results/songs/0")
                .ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;
            let name = group
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| t!("charts.top_songs").into_owned());
            let items = group
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let tracks = self.parse_and_cache_tracks(&items);
            let cover = tracks.first().and_then(|t| t.album.cover_url.clone());
            let entries = tracks
                .into_iter()
                .enumerate()
                .map(|(i, track)| ChartEntry {
                    rank: (i + 1) as u32,
                    trend: None,
                    track,
                })
                .collect();
            return Ok(Chart {
                summary: ChartSummary {
                    id: id.to_string(),
                    name,
                    cover_url: cover,
                    update_hint: Some(daily_hint),
                    play_count: 0,
                },
                description: None,
                entries,
            });
        }

        let pl = self.playlist(id).await?;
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
            summary: ChartSummary {
                id: pl.summary.id,
                name: pl.summary.name,
                cover_url: pl.summary.cover_url,
                update_hint: Some(daily_hint),
                play_count: 0,
            },
            description: pl.description,
            entries,
        })
    }

    // ---- playlists, albums, artists

    async fn user_playlists(&self, _user_id: &str) -> Result<Vec<PlaylistSummary>> {
        if !self.api.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        let items = match self
            .api
            .paginate(
                "/v1/me/library/playlists",
                &[("limit", "100".into()), ("include", "catalog".into())],
                true,
                MAX_ITEMS,
            )
            .await
        {
            Ok(v) => v,
            Err(e) if is_subscription_required(&e) => {
                // Keep any previously synced SQLite cache intact without spamming startup error toasts.
                log::info!(
                    "applemusic: CloudLibrary requires subscription; skipping playlist sync"
                );
                return unsupported("unsupported.playlists");
            }
            Err(e) => return Err(e),
        };

        let me = self.user.lock().clone();
        let mut fav_summary: Option<PlaylistSummary> = None;
        let mut rest = Vec::new();

        for item in &items {
            let Some(mut pl) = parse::parse_playlist_summary(item) else {
                continue;
            };
            // Mark user-created playlists with our UserProfile so UI splits 创建的/收藏的 cleanly.
            let can_edit = item
                .pointer("/attributes/canEdit")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if can_edit && pl.creator.is_none() {
                pl.creator = me.clone();
            }
            if pl.is_liked {
                *self.favorites_playlist_id.lock() = Some(pl.id.clone());
                pl.id = LIKED_ID.to_string();
                fav_summary = Some(pl);
            } else {
                rest.push(pl);
            }
        }

        let mut out = Vec::with_capacity(rest.len() + 1);
        out.push(fav_summary.unwrap_or_else(|| PlaylistSummary {
            id: LIKED_ID.to_string(),
            name: t!("fallback.liked_playlist").into_owned(),
            cover_url: None,
            play_count: 0,
            track_count: 0,
            creator: me,
            is_liked: true,
        }));
        out.extend(rest);
        Ok(out)
    }

    async fn playlist(&self, id: &str) -> Result<Playlist> {
        if id == LIKED_ID {
            let tracks = self.fetch_favorite_tracks().await?;
            let cover = tracks.first().and_then(|t| t.album.cover_url.clone());
            return Ok(Playlist {
                summary: PlaylistSummary {
                    id: LIKED_ID.to_string(),
                    name: t!("fallback.liked_playlist").into_owned(),
                    cover_url: cover,
                    play_count: 0,
                    track_count: tracks.len() as u64,
                    creator: self.user.lock().clone(),
                    is_liked: true,
                },
                description: None,
                tracks,
            });
        }

        let is_library = id.starts_with("p.");
        let sf = self.api.storefront().await;
        let base_path = if is_library {
            format!("/v1/me/library/playlists/{id}")
        } else {
            format!("/v1/catalog/{sf}/playlists/{id}")
        };

        let resp = self
            .api
            .api_get(
                &base_path,
                &[
                    ("include", "tracks".into()),
                    ("include[songs]", "artists,albums".into()),
                ],
                is_library,
            )
            .await?;
        let item = resp
            .pointer("/data/0")
            .ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;
        let mut summary = parse::parse_playlist_summary(item)
            .ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;
        let description = parse::parse_description(item);

        // Initial tracks may be embedded in `relationships.tracks`; follow `next` if paginated.
        let mut tracks = item
            .pointer("/relationships/tracks/data")
            .and_then(Value::as_array)
            .map(|arr| self.parse_and_cache_tracks(arr))
            .unwrap_or_default();

        if let Some(next) = item
            .pointer("/relationships/tracks/next")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let mut more = self.api.paginate(next, &[], is_library, MAX_ITEMS).await?;
            if tracks.len() + more.len() > MAX_ITEMS {
                more.truncate(MAX_ITEMS.saturating_sub(tracks.len()));
            }
            tracks.extend(self.parse_and_cache_tracks(&more));
        } else if tracks.is_empty() {
            // Some library playlists don't inline tracks on the playlist object.
            if let Ok(fetched) = self
                .fetch_playlist_tracks(&format!("{base_path}/tracks"), is_library)
                .await
            {
                tracks = fetched;
            }
        }

        if summary.track_count == 0 {
            summary.track_count = tracks.len() as u64;
        }
        if summary.cover_url.is_none() {
            summary.cover_url = tracks.first().and_then(|t| t.album.cover_url.clone());
        }

        Ok(Playlist {
            summary,
            description,
            tracks,
        })
    }

    async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        let is_library = id.starts_with("l.");
        let sf = self.api.storefront().await;
        let path = if is_library {
            format!("/v1/me/library/albums/{id}")
        } else {
            format!("/v1/catalog/{sf}/albums/{id}")
        };
        let resp = self
            .api
            .api_get(
                &path,
                &[
                    ("include", "tracks,artists".into()),
                    ("include[songs]", "artists,albums".into()),
                ],
                is_library,
            )
            .await?;
        let item = resp
            .pointer("/data/0")
            .ok_or_else(|| anyhow!(t!("error.album_missing").into_owned()))?;
        let mut summary = parse::parse_album_summary(item)
            .ok_or_else(|| anyhow!(t!("error.album_missing").into_owned()))?;

        let raw_tracks = item
            .pointer("/relationships/tracks/data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut tracks = self.parse_and_cache_tracks(&raw_tracks);

        // Fill album id/cover onto tracks if Apple omitted album relationship on embedded album tracks.
        for t in &mut tracks {
            if t.album.id.is_empty() {
                t.album.id = summary.id.clone();
            }
            if t.album.name.is_empty() {
                t.album.name = summary.name.clone();
            }
            if t.album.cover_url.is_none() {
                t.album.cover_url = summary.cover_url.clone();
            }
        }
        if summary.track_count == 0 {
            summary.track_count = tracks.len() as u64;
        }
        Ok((summary, tracks))
    }

    async fn artist(&self, id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        let sf = self.api.storefront().await;
        let cid = self.resolve_artist_catalog_id(id).await;
        let resp = self
            .api
            .api_get(
                &format!("/v1/catalog/{sf}/artists/{cid}"),
                &[
                    ("views", "top-songs".into()),
                    ("extend", "artistBio".into()),
                    ("include", "albums".into()),
                    ("include[songs]", "artists,albums".into()),
                ],
                false,
            )
            .await?;
        let item = resp
            .pointer("/data/0")
            .ok_or_else(|| anyhow!(t!("error.artist_missing").into_owned()))?;
        let summary = parse::parse_artist_summary(item)
            .ok_or_else(|| anyhow!(t!("error.artist_missing").into_owned()))?;
        let top_items = item
            .pointer("/views/top-songs/data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let tracks = self.parse_and_cache_tracks(&top_items);
        Ok((summary, tracks))
    }

    async fn artist_tracks(&self, id: &str, offset: u32, limit: u32) -> Result<Vec<Track>> {
        let sf = self.api.storefront().await;
        let cid = self.resolve_artist_catalog_id(id).await;
        let resp = self
            .api
            .api_get(
                &format!("/v1/catalog/{sf}/artists/{cid}/view/top-songs"),
                &[
                    ("offset", offset.to_string()),
                    ("limit", limit.clamp(1, 50).to_string()),
                    ("include[songs]", "artists,albums".into()),
                ],
                false,
            )
            .await?;
        let items = resp
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(self.parse_and_cache_tracks(&items))
    }

    async fn artist_albums(&self, id: &str) -> Result<Vec<AlbumSummary>> {
        let sf = self.api.storefront().await;
        let cid = self.resolve_artist_catalog_id(id).await;
        let mut items = self
            .api
            .paginate(
                &format!("/v1/catalog/{sf}/artists/{cid}/albums"),
                &[("limit", "100".into())],
                false,
                500,
            )
            .await?;
        // Sort newest first using ISO `releaseDate`.
        items.sort_by(|a, b| {
            let da = a
                .pointer("/attributes/releaseDate")
                .and_then(Value::as_str)
                .unwrap_or("");
            let db = b
                .pointer("/attributes/releaseDate")
                .and_then(Value::as_str)
                .unwrap_or("");
            db.cmp(da)
        });
        Ok(items
            .iter()
            .filter_map(parse::parse_album_summary)
            .collect())
    }

    // ---- playback & lyrics

    async fn stream(&self, track_id: &str, _quality: Quality) -> Result<PlaybackRoute> {
        let cid = self.resolve_song_catalog_id(track_id).await;
        let cached = self.previews.lock().get(&cid).cloned();
        let preview_url = match cached {
            Some(url) => Some(url),
            None => {
                let sf = self.api.storefront().await;
                self.api
                    .api_get(&format!("/v1/catalog/{sf}/songs/{cid}"), &[], false)
                    .await
                    .ok()
                    .and_then(|resp| resp.pointer("/data/0").and_then(parse::song_preview_url))
                    .inspect(|url| self.cache_preview(&cid, Some(url.clone())))
            }
        };

        // Compliant pure-Rust mode (no WebView): return Apple's official 30s AAC preview
        // marked `trial: true` so `AppState::play_substitute` automatically substitutes
        // a full-length lossless stream from another signed-in platform into `mono-audio`,
        // falling back to the 30s preview only if no substitute is found.
        if let Some(url) = preview_url {
            return Ok(PlaybackRoute::Stream(StreamSource {
                url,
                bitrate: 256,
                format: "m4a".into(),
                trial: true,
                quality: Some(Quality::Higher),
                ..Default::default()
            }));
        }

        bail!(t!("error.no_preview").into_owned())
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        if !self.api.is_logged_in() {
            return Ok(Lyrics::default());
        }
        let sf = self.api.storefront().await;
        let cid = self.resolve_song_catalog_id(track_id).await;
        if cid.starts_with("i.") {
            return Ok(Lyrics::default());
        }

        // 1. Try Apple Music's syllable-level TTML endpoint first (karaoke timing).
        for endpoint in ["syllable-lyrics", "lyrics"] {
            let path = format!("/v1/catalog/{sf}/songs/{cid}/{endpoint}");
            match self.api.api_get(&path, &[], true).await {
                Ok(resp) => {
                    if let Some(ttml) = resp
                        .pointer("/data/0/attributes/ttml")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        let parsed = Lyrics::from_ttml(ttml);
                        if !parsed.is_empty() {
                            return Ok(parsed);
                        }
                    }
                }
                Err(e) if mono_core::is_session_expired(&e) => return Err(e),
                Err(e) => {
                    log::debug!("applemusic {endpoint} for {cid} unavailable: {e}");
                }
            }
        }

        Ok(Lyrics::default())
    }

    // ---- library reads & writes

    async fn liked_track_ids(&self, _user_id: &str) -> Result<Vec<String>> {
        if !self.api.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        let tracks = self.fetch_favorite_tracks().await?;
        Ok(tracks.into_iter().map(|t| t.key.id).collect())
    }

    async fn set_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        let cid = self.resolve_song_catalog_id(track_id).await;
        let path = format!("/v1/me/ratings/songs/{cid}");
        if liked {
            self.api
                .api_put(
                    &path,
                    &[],
                    Some(json!({ "type": "ratings", "attributes": { "value": 1 } })),
                    true,
                )
                .await?;
        } else {
            self.api.api_delete(&path, &[], true).await?;
        }
        Ok(())
    }

    async fn set_playlist_subscribed(&self, playlist_id: &str, subscribed: bool) -> Result<()> {
        if subscribed {
            self.api
                .api_post(
                    "/v1/me/library",
                    &[("ids[playlists]", playlist_id.to_string())],
                    None,
                    true,
                )
                .await?;
        } else {
            self.api
                .api_delete(
                    &format!("/v1/me/library/playlists/{playlist_id}"),
                    &[],
                    true,
                )
                .await?;
        }
        Ok(())
    }

    async fn create_playlist(&self, name: &str) -> Result<PlaylistSummary> {
        let resp = self
            .api
            .api_post(
                "/v1/me/library/playlists",
                &[],
                Some(json!({ "attributes": { "name": name } })),
                true,
            )
            .await?;
        if let Some(item) = resp.pointer("/data/0")
            && let Some(mut pl) = parse::parse_playlist_summary(item)
        {
            if pl.creator.is_none() {
                pl.creator = self.user.lock().clone();
            }
            return Ok(pl);
        }
        Ok(PlaylistSummary {
            id: String::new(),
            name: name.to_string(),
            cover_url: None,
            play_count: 0,
            track_count: 0,
            creator: self.user.lock().clone(),
            is_liked: false,
        })
    }

    async fn add_to_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        let cid = self.resolve_song_catalog_id(track_id).await;
        let typ = if cid.starts_with("i.") {
            "library-songs"
        } else {
            "songs"
        };
        self.api
            .api_post(
                &format!("/v1/me/library/playlists/{playlist_id}/tracks"),
                &[],
                Some(json!({ "data": [{ "id": cid, "type": typ }] })),
                true,
            )
            .await?;
        Ok(())
    }

    async fn remove_from_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        // MusicKit requires the library track entry id (`i.*`) to delete from a library playlist.
        let items = self
            .api
            .paginate(
                &format!("/v1/me/library/playlists/{playlist_id}/tracks"),
                &[("limit", "100".into()), ("include", "catalog".into())],
                true,
                MAX_ITEMS,
            )
            .await?;
        let entry_id = items.iter().find_map(|item| {
            let raw_id = item.get("id").and_then(Value::as_str)?;
            let cat_id = parse::song_catalog_id(item);
            (raw_id == track_id || cat_id.as_deref() == Some(track_id)).then(|| raw_id.to_string())
        });
        let Some(entry_id) = entry_id else {
            bail!(t!("error.remove_track_missing").into_owned());
        };
        self.api
            .api_delete(
                &format!("/v1/me/library/playlists/{playlist_id}/tracks"),
                &[("ids[library-songs]", entry_id)],
                true,
            )
            .await?;
        Ok(())
    }

    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        if !self.api.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        let items = self
            .api
            .paginate(
                "/v1/me/library/albums",
                &[("limit", "100".into()), ("include", "catalog".into())],
                true,
                MAX_ITEMS,
            )
            .await?;
        Ok(items
            .iter()
            .filter_map(parse::parse_album_summary)
            .collect())
    }

    async fn set_album_saved(&self, album_id: &str, saved: bool) -> Result<()> {
        if saved {
            self.api
                .api_post(
                    "/v1/me/library",
                    &[("ids[albums]", album_id.to_string())],
                    None,
                    true,
                )
                .await?;
        } else {
            self.api
                .api_delete(&format!("/v1/me/library/albums/{album_id}"), &[], true)
                .await?;
        }
        Ok(())
    }

    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        if !self.api.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        let items = self
            .api
            .paginate(
                "/v1/me/library/artists",
                &[("limit", "100".into()), ("include", "catalog".into())],
                true,
                MAX_ITEMS,
            )
            .await?;
        Ok(items
            .iter()
            .filter_map(parse::parse_artist_summary)
            .collect())
    }

    async fn set_artist_followed(&self, artist_id: &str, followed: bool) -> Result<()> {
        let cid = self.resolve_artist_catalog_id(artist_id).await;
        if followed {
            self.api
                .api_post("/v1/me/favorites", &[("ids[artists]", cid)], None, true)
                .await?;
        } else {
            self.api
                .api_delete("/v1/me/favorites", &[("ids[artists]", cid)], true)
                .await?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- helpers

/// Collect personalized playlist IDs from `/v1/me/recommendations` (prioritizing
/// Apple Music's Made For You mixes like Favorites Mix / New Music Mix / Heavy Rotation).
fn collect_recommendation_playlist_ids(resp: &Value) -> Vec<String> {
    let mut personal = Vec::new();
    let mut others = Vec::new();
    let Some(groups) = resp.get("data").and_then(Value::as_array) else {
        return personal;
    };
    for group in groups {
        let is_personal = group
            .pointer("/attributes/isGroupRecommendation")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || group
                .pointer("/attributes/title/stringForDisplay")
                .and_then(Value::as_str)
                .is_some_and(|t| {
                    let l = t.to_ascii_lowercase();
                    l.contains("made for")
                        || l.contains("picks")
                        || t.contains("专属")
                        || t.contains("精选")
                        || t.contains("为你")
                });
        let Some(contents) = group
            .pointer("/relationships/contents/data")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for item in contents {
            let typ = item.get("type").and_then(Value::as_str).unwrap_or("");
            if typ != "playlists" && typ != "library-playlists" {
                continue;
            }
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let target = if is_personal || id.starts_with("pl.pm-") {
                &mut personal
            } else {
                &mut others
            };
            if !target.iter().any(|x| x == id) {
                target.push(id.to_string());
            }
        }
    }
    if personal.is_empty() {
        others
    } else {
        personal
    }
}

fn find_personal_station_id(resp: &Value) -> Option<String> {
    let groups = resp.get("data").and_then(Value::as_array)?;
    for group in groups {
        let Some(contents) = group
            .pointer("/relationships/contents/data")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for item in contents {
            if item.get("type").and_then(Value::as_str) != Some("stations") {
                continue;
            }
            let is_live = item
                .pointer("/attributes/isLive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !is_live && let Some(id) = item.get("id").and_then(Value::as_str) {
                return Some(id.to_string());
            }
        }
    }
    None
}

/// Round-robin over mixes without duplicates.
fn interleave(lists: Vec<Vec<Track>>, max: usize) -> Vec<Track> {
    let mut seen = HashSet::new();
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
