//! YouTube Music provider.
//!
//! Pure-Rust InnerTube (`WEB_REMIX` + `IOS` / `ANDROID_VR`) client:
//! - Anonymous browsing, search and M4A/AAC playback work without sign-in.
//! - Account sign-in uses browser Cookie / Request Headers (`SAPISIDHASH`) so
//!   users never have to set up Google Cloud OAuth apps.
//! - Lyrics query YouTube Music first and fall back to LRCLIB for time-synced LRC.
//! - Comments come from YouTube's standard `WEB` `/next` endpoint; signed in,
//!   the response carries like / unlike actions and `createCommentParams`.

pub mod auth;
mod innertube;
rust_i18n::i18n!("locales", fallback = "en");

/// The platform's key and its `plugin.json`.
pub const ID: mono_core::ProviderId = mono_core::ProviderId::from_static("ytmusic");
pub const MANIFEST: &str = include_str!("../plugin.json");
mono_plugin::export_provider!(YouTubeMusicProvider::new(), "../plugin.json");

use rust_i18n::t;

mod lyrics;
mod parse;
mod stream;

use std::collections::HashMap;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use mono_core::{
    AlbumSummary, ArtistSummary, Capabilities, Capability, Chart, ChartEntry, ChartSummary,
    Comment, CommentPage, HomeSection, LoginChallenge, LoginMethod, Lyrics, MusicProvider,
    PlaybackRoute, Playlist, PlaylistSummary, ProviderCapabilities, ProviderId, Quality,
    SearchKind, SearchPage, SearchResults, Track, UserProfile, unsupported,
};
use parking_lot::Mutex;
use serde_json::{Value, json};

use auth::YtmSession;
use innertube::InnerTube;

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
    Capability::Lyrics,
    Capability::Radio,
    Capability::Qualities,
    Capability::Comments,
    Capability::CommentWrite,
    Capability::Charts,
]);

/// Official YouTube Music search filter params (base64 protobuf).
const SEARCH_PARAM_SONGS: &str = "EgWKAQIIAWoMEAMQBBAJEAoQBRAV";
const SEARCH_PARAM_ALBUMS: &str = "EgWKAQIYAWoMEAMQBBAJEAoQBRAV";
const SEARCH_PARAM_ARTISTS: &str = "EgWKAQIgAWoMEAMQBBAJEAoQBRAV";
const SEARCH_PARAM_PLAYLISTS: &str = "EgeKAQQoAEABagoQAxAEEAkQChAFEBU%3D";

type ArtistAlbumsEntry = (Vec<AlbumSummary>, Option<(String, Option<String>)>);

pub struct YouTubeMusicProvider {
    it: InnerTube,
    /// Cached logged-in profile (used to classify owned vs subscribed playlists).
    user: Mutex<Option<UserProfile>>,
    /// Cached tracks by videoId so `lyrics()` can query LRCLIB with title/artist/duration.
    track_cache: Mutex<HashMap<String, Track>>,
    /// Cached `album browseId -> OLAK... audioPlaylistId` for saving/unsaving albums.
    album_playlist_ids: Mutex<HashMap<String, String>>,
    /// Cached `artist browseId -> (inline albums, optional full-albums browse endpoint)`.
    artist_albums_cache: Mutex<HashMap<String, ArtistAlbumsEntry>>,
    /// Cached `videoId -> next continuation token` for comment pagination.
    comment_cursors: Mutex<HashMap<String, String>>,
    /// `commentId -> like / unlike actions` seen in signed-in comment pages.
    comment_actions: Mutex<HashMap<String, parse::CommentActions>>,
    /// `videoId -> createCommentParams` for posting.
    comment_create: Mutex<HashMap<String, String>>,
}

impl Default for YouTubeMusicProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl YouTubeMusicProvider {
    pub fn new() -> Self {
        Self {
            it: InnerTube::new(),
            user: Mutex::new(None),
            track_cache: Mutex::new(HashMap::new()),
            album_playlist_ids: Mutex::new(HashMap::new()),
            artist_albums_cache: Mutex::new(HashMap::new()),
            comment_cursors: Mutex::new(HashMap::new()),
            comment_actions: Mutex::new(HashMap::new()),
            comment_create: Mutex::new(HashMap::new()),
        }
    }

    /// Keep the like / post tokens of a comments response for later writes.
    fn remember_comment_tokens(&self, video_id: &str, resp: &Value) {
        if let Some(params) = parse::create_comment_params(resp) {
            self.comment_create
                .lock()
                .insert(video_id.to_string(), params);
        }
        let states = parse::comment_states(resp);
        if states.is_empty() {
            return;
        }
        let mut actions = self.comment_actions.lock();
        if actions.len() > 5000 {
            actions.clear();
        }
        for (id, (_, a)) in states {
            if a.like.is_some() || a.unlike.is_some() {
                actions.insert(id, a);
            }
        }
    }

    fn remember_tracks(&self, tracks: &[Track]) {
        if tracks.is_empty() {
            return;
        }
        let mut cache = self.track_cache.lock();
        if cache.len() > 2000 {
            cache.clear();
        }
        for t in tracks {
            cache.insert(t.id().to_string(), t.clone());
        }
    }

    /// Raw InnerTube `WEB_REMIX` call, exposed for `examples/`.
    #[doc(hidden)]
    pub async fn raw_web_remix(&self, endpoint: &str, body: Value) -> Result<Value> {
        self.it.web_remix(endpoint, body).await
    }

    /// Raw InnerTube `WEB` (www.youtube.com) call, exposed for `examples/`.
    #[doc(hidden)]
    pub async fn raw_web_youtube(&self, endpoint: &str, body: Value) -> Result<Value> {
        self.it.web_youtube(endpoint, body).await
    }

    async fn fetch_user_profile(&self) -> Result<Option<UserProfile>> {
        if !self.is_logged_in() {
            return Ok(None);
        }
        let v = self
            .it
            .web_remix(
                "account/account_menu",
                json!({ "deviceTheme": "DEVICE_THEME_SELECTED" }),
            )
            .await?;
        let user = parse::parse_account_profile(&v);
        *self.user.lock() = user.clone();
        Ok(user)
    }

    async fn resolve_album_playlist_id(&self, album_id: &str) -> Result<String> {
        if album_id.starts_with("OLAK") {
            return Ok(album_id.to_string());
        }
        if let Some(pid) = self.album_playlist_ids.lock().get(album_id).cloned() {
            return Ok(pid);
        }
        let v = self
            .it
            .web_remix("browse", json!({ "browseId": album_id }))
            .await?;
        if let Some(parsed) = parse::parse_album(album_id, &v)
            && let Some(pid) = parsed.audio_playlist_id
        {
            self.album_playlist_ids
                .lock()
                .insert(album_id.to_string(), pid.clone());
            return Ok(pid);
        }
        bail!(t!("error.album_collection").into_owned())
    }
}

#[async_trait]
impl MusicProvider for YouTubeMusicProvider {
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

    fn export_session(&self) -> Option<String> {
        let s = self.it.session.lock();
        if !s.is_valid() {
            return None;
        }
        serde_json::to_string(&*s).ok()
    }

    fn import_session(&self, session: &str) {
        if let Ok(s) = serde_json::from_str::<YtmSession>(session) {
            if let Some(vd) = &s.visitor_data {
                *self.it.visitor_data.lock() = Some(vd.clone());
            }
            *self.it.session.lock() = s;
        }
    }

    fn is_logged_in(&self) -> bool {
        self.it.is_logged_in()
    }

    fn session_health(&self) -> Option<&mono_core::SessionHealth> {
        Some(&self.it.health)
    }

    fn logout(&self) {
        *self.it.session.lock() = YtmSession::default();
        *self.user.lock() = None;
    }

    async fn login_start(&self, method: LoginMethod) -> Result<LoginChallenge> {
        if method != LoginMethod::BrowserCookie {
            return unsupported("unsupported.login_method");
        }
        Ok(LoginChallenge::Cookie {
            open_url: "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F".into(),
            instructions: t!("login.instructions").into_owned(),
            placeholder: t!("login.placeholder").into_owned(),
        })
    }

    async fn login_complete(&self, challenge: &LoginChallenge, input: &str) -> Result<()> {
        let LoginChallenge::Cookie { .. } = challenge else {
            return unsupported("unsupported.login_method");
        };
        let session = auth::parse_pasted_credentials(input)?;
        let prev = self.it.session.lock().clone();
        if let Some(vd) = &session.visitor_data {
            *self.it.visitor_data.lock() = Some(vd.clone());
        }
        *self.it.session.lock() = session;

        // Verify the pasted session actually authenticates with YouTube Music.
        match self.fetch_user_profile().await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => {
                *self.it.session.lock() = prev;
                bail!(t!("login.invalid_cookie").into_owned());
            }
            Err(e) => {
                *self.it.session.lock() = prev;
                Err(e)
            }
        }
    }

    async fn current_user(&self) -> Result<Option<UserProfile>> {
        self.fetch_user_profile().await
    }

    async fn home(&self) -> Result<Vec<HomeSection>> {
        let first = self
            .it
            .web_remix("browse", json!({ "browseId": "FEmusic_home" }))
            .await?;
        let (mut sections, mut quick_picks) = parse::parse_home_shelves(&first);

        // Authenticated `FEmusic_home` puts songs/videos on page 0 and curated
        // playlist shelves on pages 1..=3. Follow continuations so Home is rich.
        let mut cont = parse::find_continuation_token(&first);
        for _ in 0..3 {
            let Some(tok) = cont.take() else { break };
            let Ok(next_v) = self
                .it
                .web_remix("browse", json!({ "continuation": tok }))
                .await
            else {
                break;
            };
            let (more_sections, more_picks) = parse::parse_home_shelves(&next_v);
            sections.extend(more_sections);
            quick_picks.extend(more_picks);
            cont = parse::find_continuation_token(&next_v);
        }

        // Fallback to Explore if Home still yielded no playlist grids.
        if sections.is_empty()
            && let Ok(exp) = self
                .it
                .web_remix("browse", json!({ "browseId": "FEmusic_explore" }))
                .await
        {
            let (exp_sections, exp_picks) = parse::parse_home_shelves(&exp);
            sections.extend(exp_sections);
            quick_picks.extend(exp_picks);
        }

        if self.is_logged_in() || !quick_picks.is_empty() {
            sections.insert(
                0,
                HomeSection::DailyHero {
                    title: t!("home.quick_picks").into_owned(),
                    subtitle: if self.is_logged_in() {
                        t!("home.quick_picks_personal").into_owned()
                    } else {
                        t!("home.quick_picks_popular").into_owned()
                    },
                },
            );
        }

        self.remember_tracks(&quick_picks);
        Ok(sections)
    }

    async fn charts(&self) -> Result<Vec<ChartSummary>> {
        let global_res = self
            .it
            .web_remix(
                "browse",
                json!({ "browseId": "FEmusic_charts", "formData": { "selectedValues": ["ZZ"] } }),
            )
            .await;
        let local_res = self
            .it
            .web_remix("browse", json!({ "browseId": "FEmusic_charts" }))
            .await;
        let mut out = Vec::new();
        if let Ok(v) = &global_res {
            out.extend(parse::parse_charts(v));
        }
        if let Ok(v) = &local_res {
            for c in parse::parse_charts(v) {
                if !out.iter().any(|x| x.id == c.id) {
                    out.push(c);
                }
            }
        }
        if out.is_empty()
            && let Err(e) = local_res
        {
            return Err(e);
        }
        out.truncate(8);
        Ok(out)
    }

    async fn chart(&self, id: &str) -> Result<Chart> {
        let pl = self.playlist(id).await?;
        let summary = ChartSummary {
            id: pl.summary.id,
            name: pl.summary.name,
            cover_url: pl.summary.cover_url,
            update_hint: None,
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

    async fn radio(&self, seed: Option<&str>) -> Result<Vec<Track>> {
        let seed = match seed {
            Some(id) => id.to_string(),
            // Personal station: the radio of a random quick pick.
            None => {
                let v = self
                    .it
                    .web_remix("browse", json!({ "browseId": "FEmusic_home" }))
                    .await?;
                let (_, picks) = parse::parse_home_shelves(&v);
                if picks.is_empty() {
                    return Ok(Vec::new());
                }
                let i = mono_core::now_ms() as usize % picks.len().min(20);
                picks[i].id().to_string()
            }
        };
        let next = self
            .it
            .web_remix(
                "next",
                json!({
                    "videoId": seed,
                    "playlistId": format!("RDAMVM{seed}"),
                    "isAudioOnly": true,
                }),
            )
            .await?;
        let mut items = Vec::new();
        parse::collect_by_key(&next, "playlistPanelVideoRenderer", &mut items);
        let tracks: Vec<Track> = items
            .into_iter()
            .filter_map(parse_panel_video)
            .filter(|t| t.id() != seed)
            .collect();
        self.remember_tracks(&tracks);
        Ok(tracks)
    }

    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        let v = self
            .it
            .web_remix("browse", json!({ "browseId": "FEmusic_home" }))
            .await?;
        let (_, mut tracks) = parse::parse_home_shelves(&v);

        // If home gave too few songs (e.g. only playlists), pull a radio / mix from the first song
        // or the first recommended playlist.
        if tracks.len() < 10
            && let Some(first_id) = tracks.first().map(|t| t.id().to_string())
            && let Ok(next) = self
                .it
                .web_remix(
                    "next",
                    json!({
                        "videoId": first_id,
                        "playlistId": format!("RDAMVM{first_id}"),
                        "isAudioOnly": true,
                    }),
                )
                .await
        {
            let mut panel_items = Vec::new();
            parse::collect_by_key(&next, "playlistPanelVideoRenderer", &mut panel_items);
            for item in panel_items {
                if let Some(t) = parse_panel_video(item)
                    && !tracks.iter().any(|e| e.id() == t.id())
                {
                    tracks.push(t);
                }
            }
        }
        self.remember_tracks(&tracks);
        Ok(tracks)
    }

    async fn user_playlists(&self, _user_id: &str) -> Result<Vec<PlaylistSummary>> {
        if !self.is_logged_in() {
            return Ok(Vec::new());
        }
        let v = self
            .it
            .web_remix("browse", json!({ "browseId": "FEmusic_liked_playlists" }))
            .await?;
        let user = self.user.lock().clone();
        Ok(parse::parse_library_playlists(&v, user.as_ref()))
    }

    async fn playlist(&self, id: &str) -> Result<Playlist> {
        let browse_id = parse::playlist_browse_id(id);
        let v = self
            .it
            .web_remix("browse", json!({ "browseId": browse_id }))
            .await?;
        let (mut playlist, mut cont) = parse::parse_playlist(id, &v)
            .ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;

        // Follow up to 4 continuation pages (~500 tracks) so large playlists load smoothly.
        for _ in 0..4 {
            let Some(token) = cont.take() else {
                break;
            };
            let Ok(next_v) = self
                .it
                .web_remix("browse", json!({ "continuation": token }))
                .await
            else {
                break;
            };
            let (more, next_tok) = parse::parse_playlist_continuation(&next_v);
            if more.is_empty() {
                break;
            }
            playlist.tracks.extend(more);
            cont = next_tok;
        }
        playlist.summary.track_count = playlist
            .summary
            .track_count
            .max(playlist.tracks.len() as u64);
        self.remember_tracks(&playlist.tracks);
        Ok(playlist)
    }

    async fn search_suggestions(&self, keyword: &str) -> Result<Vec<String>> {
        let v = self
            .it
            .web_remix("music/get_search_suggestions", json!({ "input": keyword }))
            .await?;
        let mut found = Vec::new();
        parse::collect_by_key(&v, "searchSuggestionRenderer", &mut found);
        let words: Vec<String> = found
            .into_iter()
            .map(|r| parse::runs_text(&r["suggestion"]))
            .collect();
        Ok(mono_core::clean_keywords(words, 10))
    }

    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        _offset: u32,
        limit: u32,
    ) -> Result<SearchPage> {
        let params = match kind {
            SearchKind::Tracks => SEARCH_PARAM_SONGS,
            SearchKind::Albums => SEARCH_PARAM_ALBUMS,
            SearchKind::Artists => SEARCH_PARAM_ARTISTS,
            SearchKind::Playlists => SEARCH_PARAM_PLAYLISTS,
        };
        let v = self
            .it
            .web_remix(
                "search",
                json!({
                    "query": keyword,
                    "params": params,
                }),
            )
            .await?;

        let mut list_items = Vec::new();
        parse::collect_by_key(&v, "musicResponsiveListItemRenderer", &mut list_items);
        let max = limit.max(20) as usize;

        let results = match kind {
            SearchKind::Tracks => {
                let mut tracks: Vec<Track> = list_items
                    .iter()
                    .filter_map(|it| parse::parse_track_from_list_item(it, None, None))
                    .take(max)
                    .collect();
                // Fallback without filter if Songs filter returned empty.
                if tracks.is_empty()
                    && let Ok(unfiltered) = self
                        .it
                        .web_remix("search", json!({ "query": keyword }))
                        .await
                {
                    let mut fallback_items = Vec::new();
                    parse::collect_by_key(
                        &unfiltered,
                        "musicResponsiveListItemRenderer",
                        &mut fallback_items,
                    );
                    tracks = fallback_items
                        .iter()
                        .filter_map(|it| parse::parse_track_from_list_item(it, None, None))
                        .take(max)
                        .collect();
                }
                self.remember_tracks(&tracks);
                SearchResults::Tracks(tracks)
            }
            SearchKind::Playlists => {
                let mut playlists: Vec<PlaylistSummary> = list_items
                    .iter()
                    .filter_map(|it| parse::parse_playlist_from_list_item(it))
                    .take(max)
                    .collect();
                if playlists.is_empty() {
                    let mut two_rows = Vec::new();
                    parse::collect_by_key(&v, "musicTwoRowItemRenderer", &mut two_rows);
                    playlists = two_rows
                        .iter()
                        .filter_map(|it| parse::parse_playlist_from_two_row(it))
                        .take(max)
                        .collect();
                }
                SearchResults::Playlists(playlists)
            }
            SearchKind::Albums => {
                let mut albums: Vec<AlbumSummary> = list_items
                    .iter()
                    .filter_map(|it| parse::parse_album_from_list_item(it))
                    .take(max)
                    .collect();
                if albums.is_empty() {
                    let mut two_rows = Vec::new();
                    parse::collect_by_key(&v, "musicTwoRowItemRenderer", &mut two_rows);
                    albums = two_rows
                        .iter()
                        .filter_map(|it| parse::parse_album_from_two_row(it))
                        .take(max)
                        .collect();
                }
                SearchResults::Albums(albums)
            }
            SearchKind::Artists => {
                let artists: Vec<ArtistSummary> = list_items
                    .iter()
                    .filter_map(|it| parse::parse_artist_from_list_item(it))
                    .take(max)
                    .collect();
                SearchResults::Artists(artists)
            }
        };

        let total = match &results {
            SearchResults::Tracks(v) => v.len() as u64,
            SearchResults::Playlists(v) => v.len() as u64,
            SearchResults::Albums(v) => v.len() as u64,
            SearchResults::Artists(v) => v.len() as u64,
        };
        Ok(SearchPage { total, results })
    }

    async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        let v = self
            .it
            .web_remix("browse", json!({ "browseId": id }))
            .await?;
        let parsed = parse::parse_album(id, &v)
            .ok_or_else(|| anyhow!(t!("error.album_missing").into_owned()))?;
        if let Some(pid) = parsed.audio_playlist_id {
            self.album_playlist_ids.lock().insert(id.to_string(), pid);
        }
        self.remember_tracks(&parsed.tracks);
        Ok((parsed.summary, parsed.tracks))
    }

    async fn artist(&self, id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        let v = self
            .it
            .web_remix("browse", json!({ "browseId": id }))
            .await?;
        let parsed = parse::parse_artist(id, &v)
            .ok_or_else(|| anyhow!(t!("error.artist_missing").into_owned()))?;
        self.remember_tracks(&parsed.hot_tracks);
        self.artist_albums_cache
            .lock()
            .insert(id.to_string(), (parsed.albums, parsed.all_albums_browse));
        Ok((parsed.summary, parsed.hot_tracks))
    }

    async fn artist_albums(&self, id: &str) -> Result<Vec<AlbumSummary>> {
        let cached = self.artist_albums_cache.lock().get(id).cloned();
        let (inline, browse) = match cached {
            Some(c) => c,
            None => {
                let v = self
                    .it
                    .web_remix("browse", json!({ "browseId": id }))
                    .await?;
                let parsed = parse::parse_artist(id, &v)
                    .ok_or_else(|| anyhow!(t!("error.artist_missing").into_owned()))?;
                (parsed.albums, parsed.all_albums_browse)
            }
        };
        if let Some((bid, params)) = browse {
            let mut body = json!({ "browseId": bid });
            if let Some(p) = params
                && let Value::Object(map) = &mut body
            {
                map.insert("params".into(), Value::String(p));
            }
            if let Ok(v) = self.it.web_remix("browse", body).await {
                let full = parse::parse_albums_page(&v, "");
                if !full.is_empty() {
                    return Ok(full);
                }
            }
        }
        Ok(inline)
    }

    async fn stream(&self, track_id: &str, quality: Quality) -> Result<PlaybackRoute> {
        let src = stream::resolve_stream(&self.it, track_id, quality).await?;
        Ok(PlaybackRoute::Stream(src))
    }

    async fn track_qualities(&self, _track_id: &str) -> Result<Vec<Quality>> {
        // YouTube Music delivers AAC 128kbps (Standard) and up to 256kbps (Higher, Premium).
        Ok(vec![Quality::Standard, Quality::Higher])
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let meta = self.track_cache.lock().get(track_id).cloned();
        lyrics::fetch_lyrics(&self.it, track_id, meta.as_ref()).await
    }

    async fn liked_track_ids(&self, _user_id: &str) -> Result<Vec<String>> {
        if !self.is_logged_in() {
            return Ok(Vec::new());
        }
        let pl = self.playlist("LM").await?;
        Ok(pl.tracks.into_iter().map(|t| t.key.id).collect())
    }

    async fn set_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        if !self.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        let endpoint = if liked {
            "like/like"
        } else {
            "like/removelike"
        };
        self.it
            .web_remix(endpoint, json!({ "target": { "videoId": track_id } }))
            .await?;
        Ok(())
    }

    async fn set_playlist_subscribed(&self, playlist_id: &str, subscribed: bool) -> Result<()> {
        if !self.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        let endpoint = if subscribed {
            "like/like"
        } else {
            "like/removelike"
        };
        let pid = parse::strip_vl(playlist_id);
        self.it
            .web_remix(endpoint, json!({ "target": { "playlistId": pid } }))
            .await?;
        Ok(())
    }

    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        if !self.is_logged_in() {
            return Ok(Vec::new());
        }
        let v = self
            .it
            .web_remix("browse", json!({ "browseId": "FEmusic_liked_albums" }))
            .await?;
        Ok(parse::parse_albums_page(&v, ""))
    }

    async fn set_album_saved(&self, album_id: &str, saved: bool) -> Result<()> {
        if !self.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        let pid = self.resolve_album_playlist_id(album_id).await?;
        let endpoint = if saved {
            "like/like"
        } else {
            "like/removelike"
        };
        self.it
            .web_remix(endpoint, json!({ "target": { "playlistId": pid } }))
            .await?;
        Ok(())
    }

    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        if !self.is_logged_in() {
            return Ok(Vec::new());
        }
        let v = self
            .it
            .web_remix(
                "browse",
                json!({ "browseId": "FEmusic_library_corpus_artists" }),
            )
            .await?;
        let mut artists = parse::parse_library_artists(&v);
        if artists.is_empty()
            && let Ok(v2) = self
                .it
                .web_remix(
                    "browse",
                    json!({ "browseId": "FEmusic_library_corpus_track_artists" }),
                )
                .await
        {
            artists = parse::parse_library_artists(&v2);
        }
        Ok(artists)
    }

    async fn set_artist_followed(&self, artist_id: &str, followed: bool) -> Result<()> {
        if !self.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        let endpoint = if followed {
            "subscription/subscribe"
        } else {
            "subscription/unsubscribe"
        };
        self.it
            .web_remix(endpoint, json!({ "channelIds": [artist_id] }))
            .await?;
        Ok(())
    }

    async fn set_comment_liked(
        &self,
        _track_id: &str,
        comment_id: &str,
        liked: bool,
    ) -> Result<()> {
        if !self.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        let action = {
            let actions = self.comment_actions.lock();
            let a = actions.get(comment_id);
            if liked {
                a.and_then(|a| a.like.clone())
            } else {
                a.and_then(|a| a.unlike.clone())
            }
        };
        let Some(action) = action else {
            bail!(t!("error.comment_like_unsupported").into_owned());
        };
        self.it
            .web_youtube(
                "comment/perform_comment_action",
                json!({ "actions": [action] }),
            )
            .await?;
        Ok(())
    }

    async fn post_comment(&self, track_id: &str, content: &str) -> Result<Comment> {
        if !self.is_logged_in() {
            bail!(t!("error.login_required").into_owned());
        }
        let params = self.comment_create.lock().get(track_id).cloned();
        let Some(params) = params else {
            bail!(t!("error.comments_disabled").into_owned());
        };
        let resp = self
            .it
            .web_youtube(
                "comment/create_comment",
                json!({ "commentText": content, "createCommentParams": params }),
            )
            .await?;
        self.remember_comment_tokens(track_id, &resp);
        if let Some(c) = parse::parse_comments_page(&resp).0.into_iter().next() {
            return Ok(c);
        }
        let me = self.user.lock().clone().unwrap_or(UserProfile {
            id: String::new(),
            nickname: t!("fallback.me").into_owned(),
            avatar_url: None,
        });
        Ok(Comment {
            id: format!("local-{}", mono_core::now_ms()),
            user: me,
            content: content.to_string(),
            time_ms: mono_core::now_ms(),
            liked_count: 0,
            liked: false,
            location: None,
            reply_to: None,
        })
    }

    async fn comments(&self, track_id: &str, offset: u32, _limit: u32) -> Result<CommentPage> {
        if offset == 0 {
            let next = self
                .it
                .web_youtube("next", json!({ "videoId": track_id }))
                .await?;
            let init = parse::find_comments_init(&next);
            let Some(primary_tok) = init.hot_token.or_else(|| init.latest_token.clone()) else {
                return Ok(CommentPage::default());
            };

            let resp = self
                .it
                .web_youtube("next", json!({ "continuation": primary_tok }))
                .await?;
            self.remember_comment_tokens(track_id, &resp);
            let (hot_or_all, hdr_total, primary_next) = parse::parse_comments_page(&resp);

            let (hot, comments, next_tok, extra_total) = match init.latest_token {
                Some(latest_tok) => {
                    if let Ok(latest_resp) = self
                        .it
                        .web_youtube("next", json!({ "continuation": latest_tok }))
                        .await
                    {
                        self.remember_comment_tokens(track_id, &latest_resp);
                        let (latest_comments, l_total, latest_next) =
                            parse::parse_comments_page(&latest_resp);
                        (hot_or_all, latest_comments, latest_next, l_total)
                    } else {
                        (hot_or_all.clone(), hot_or_all, primary_next, 0)
                    }
                }
                None => (hot_or_all.clone(), hot_or_all, primary_next, 0),
            };

            let mut cursors = self.comment_cursors.lock();
            match &next_tok {
                Some(tok) => {
                    cursors.insert(track_id.to_string(), tok.clone());
                }
                None => {
                    cursors.remove(track_id);
                }
            }

            let total = init
                .total
                .max(hdr_total)
                .max(extra_total)
                .max(comments.len() as u64);

            return Ok(CommentPage {
                total,
                hot,
                comments,
                has_more: next_tok.is_some(),
            });
        }

        let Some(tok) = self.comment_cursors.lock().get(track_id).cloned() else {
            return Ok(CommentPage::default());
        };
        let resp = self
            .it
            .web_youtube("next", json!({ "continuation": tok }))
            .await?;
        self.remember_comment_tokens(track_id, &resp);
        let (comments, hdr_total, next_tok) = parse::parse_comments_page(&resp);
        let mut cursors = self.comment_cursors.lock();
        match &next_tok {
            Some(tok) => {
                cursors.insert(track_id.to_string(), tok.clone());
            }
            None => {
                cursors.remove(track_id);
            }
        }
        Ok(CommentPage {
            total: hdr_total.max(comments.len() as u64),
            hot: Vec::new(),
            comments,
            has_more: next_tok.is_some(),
        })
    }
}

fn parse_panel_video(item: &Value) -> Option<Track> {
    let id = item["videoId"].as_str().filter(|s| !s.is_empty())?;
    let name = parse::runs_text(&item["title"]).trim().to_string();
    if name.is_empty() {
        return None;
    }
    let duration_ms = parse::parse_duration_ms(&parse::runs_text(&item["lengthText"])).unwrap_or(0);
    let mut artists = Vec::new();
    if let Some(runs) = item["longBylineText"]["runs"]
        .as_array()
        .or_else(|| item["shortBylineText"]["runs"].as_array())
    {
        for r in runs {
            let text = r["text"].as_str().unwrap_or("").trim();
            if text.is_empty() || matches!(text, "•" | "·" | "&" | ",") {
                continue;
            }
            if let Some(bid) = r["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str()
                && bid.starts_with("UC")
            {
                artists.push(mono_core::Artist {
                    id: bid.to_string(),
                    name: text.to_string(),
                });
            }
        }
    }
    if artists.is_empty() {
        let by = parse::runs_text(&item["shortBylineText"]);
        if !by.trim().is_empty() {
            artists.push(mono_core::Artist {
                id: String::new(),
                name: by.trim().to_string(),
            });
        }
    }
    Some(Track {
        key: mono_core::TrackKey {
            provider: crate::ID,
            id: id.to_string(),
        },
        name,
        alias: None,
        artists,
        album: mono_core::Album {
            id: String::new(),
            name: String::new(),
            cover_url: parse::best_thumbnail(item),
        },
        duration_ms,
        vip: false,
    })
}
