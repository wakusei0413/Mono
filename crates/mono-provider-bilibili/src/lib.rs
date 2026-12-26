//! Bilibili provider: Bilibili as an audio platform.
//!
//! Every video plays as audio (the DASH audio stream, never the picture).
//! A video's parts (分P) are tracks, a video with several parts is an
//! album, 合集 / 系列 are albums of their creator, favourites folders are
//! playlists and a private folder named "Mono" is the user's liked list.
//! Uploaders are creators (Mono's artists). Subtitles are the lyrics.
//!
//! All requests go straight from the user's device to Bilibili.

mod client;
pub mod parse;
rust_i18n::i18n!("locales", fallback = "en");

/// The platform's key and its `plugin.json`.
pub const ID: mono_core::ProviderId = mono_core::ProviderId::from_static("bilibili");
pub const MANIFEST: &str = include_str!("../plugin.json");
mono_plugin::export_provider!(crate::BilibiliProvider::new(), "../plugin.json");

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use futures::future::join_all;
use mono_core::{
    AlbumSummary, ArtistSummary, Capabilities, Capability, Chapter, Chart, ChartEntry,
    ChartSummary, Comment, CommentPage, HomeSection, LoginChallenge, LoginMethod, LoginStatus,
    Lyrics, MusicProvider, PlaybackRoute, Playlist, PlaylistSummary, ProviderCapabilities,
    ProviderId, QrImage, QrVariant, Quality, SearchKind, SearchPage, SearchResults, SessionHealth,
    StreamSource, Track, UserProfile, unsupported,
};
use mono_plugin::time::sleep;
use parking_lot::Mutex;
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use client::{API, Client, REFERER, UA};
use parse::{bvid_of, cid_of, u64_of};

/// Id of the virtual playlist backed by the "Mono" favourites folder.
pub const LIKED_ID: &str = "mono";
/// Title of the favourites folder that holds the liked list.
pub const LIKED_FOLDER: &str = "Mono";

const PASSPORT: &str = "https://passport.bilibili.com";
/// Favourite resource type of a video.
const RES_VIDEO: u64 = 2;
/// Bilibili caps favourites pages at 20 items.
const FAV_PAGE: u32 = 20;
/// Upper bound for paged reads (folders, followings, 合集).
const MAX_PAGES: u32 = 60;
/// How many paged reads run at once.
const PARALLEL: usize = 2;
/// Short delay between paged request batches to avoid triggering risk control.
const PAGE_PACE: Duration = Duration::from_millis(150);

const LOGIN_METHODS: &[LoginMethod] = &[LoginMethod::Qr(QrVariant::App)];
const FEATURES: Capabilities = Capabilities::of(&[
    Capability::Home,
    Capability::Charts,
    Capability::UserPlaylists,
    Capability::LikedTracks,
    Capability::Like,
    Capability::SubscribePlaylist,
    Capability::FollowedArtists,
    Capability::Albums,
    Capability::Artists,
    Capability::ArtistAlbums,
    Capability::Lyrics,
    Capability::Qualities,
    Capability::Comments,
    Capability::CommentWrite,
    Capability::LikeCount,
    Capability::PlaylistWrite,
    Capability::Radio,
]);

/// Audio stream ids of the DASH `audio` list.
const AUDIO_64K: u64 = 30216;
const AUDIO_132K: u64 = 30232;
const AUDIO_192K: u64 = 30280;
const AUDIO_HIRES: u64 = 30251;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedSession {
    cookies: BTreeMap<String, String>,
    /// Id of the "Mono" favourites folder, so renaming it keeps the link.
    liked_folder: Option<u64>,
}

/// What the player needs about one video, cached per `BV…`.
#[derive(Clone)]
struct VideoInfo {
    aid: u64,
    /// `(cid, duration in ms)` per part.
    parts: Vec<(u64, u64)>,
    view: Arc<Value>,
}

pub struct BilibiliProvider {
    client: Client,
    user: Mutex<Option<UserProfile>>,
    liked_folder: Mutex<Option<u64>>,
    videos: Mutex<HashMap<String, VideoInfo>>,
    /// `/x/player/wbi/v2` per `(bvid, cid)`: subtitles and chapters.
    player_info: Mutex<HashMap<(String, u64), Arc<Value>>>,
    /// Cached creator display names keyed by `mid`.
    creator_names: Mutex<HashMap<String, String>>,
    /// Pages already served by the personal station.
    feed_index: Mutex<u32>,
}

impl Default for BilibiliProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl BilibiliProvider {
    pub fn new() -> Self {
        Self {
            client: Client::new(),
            user: Mutex::new(None),
            liked_folder: Mutex::new(None),
            videos: Mutex::new(HashMap::new()),
            player_info: Mutex::new(HashMap::new()),
            creator_names: Mutex::new(HashMap::new()),
            feed_index: Mutex::new(0),
        }
    }

    /// Raw signed GET, for probing endpoints in examples.
    #[doc(hidden)]
    pub async fn raw_get(&self, url: &str, params: &[(&str, String)], wbi: bool) -> Result<Value> {
        if wbi {
            self.client.get_wbi(url, params).await
        } else {
            self.client.get_raw(url, params).await
        }
    }

    fn my_mid(&self) -> Option<String> {
        self.user
            .lock()
            .as_ref()
            .map(|u| u.id.clone())
            .or_else(|| self.client.cookie("DedeUserID"))
    }

    async fn require_mid(&self) -> Result<String> {
        if let Some(mid) = self.my_mid() {
            return Ok(mid);
        }
        self.current_user()
            .await?
            .map(|u| u.id)
            .ok_or_else(|| anyhow!(t!("error.login_required").into_owned()))
    }

    // ------------------------------------------------------------ videos

    async fn video_info(&self, bvid: &str) -> Result<VideoInfo> {
        if let Some(info) = self.videos.lock().get(bvid).cloned() {
            return Ok(info);
        }
        let v = self
            .client
            .get(
                &format!("{API}/x/web-interface/view"),
                &[("bvid", bvid.to_string())],
            )
            .await?;
        let data = v["data"].clone();
        let parts: Vec<(u64, u64)> = data["pages"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                (
                    u64_of(&p["cid"]),
                    u64_of(&p["duration"]).saturating_mul(1000),
                )
            })
            .collect();
        let info = VideoInfo {
            aid: u64_of(&data["aid"]),
            parts: if parts.is_empty() {
                vec![(
                    u64_of(&data["cid"]),
                    u64_of(&data["duration"]).saturating_mul(1000),
                )]
            } else {
                parts
            },
            view: Arc::new(data),
        };
        if info.aid == 0 {
            bail!(t!("error.video_missing").into_owned());
        }
        let mut cache = self.videos.lock();
        if cache.len() > 64 {
            cache.clear();
            cache.shrink_to_fit();
        }
        cache.insert(bvid.to_string(), info.clone());
        Ok(info)
    }

    /// `(bvid, aid, cid, part duration)` for a track id.
    async fn resolve(&self, track_id: &str) -> Result<(String, u64, u64, u64)> {
        let bvid = bvid_of(track_id).to_string();
        let info = self.video_info(&bvid).await?;
        let (cid, dur) = match cid_of(track_id) {
            Some(cid) => info
                .parts
                .iter()
                .copied()
                .find(|(c, _)| *c == cid)
                .unwrap_or((cid, 0)),
            None => info.parts.first().copied().unwrap_or((0, 0)),
        };
        if cid == 0 {
            bail!(t!("error.video_missing").into_owned());
        }
        Ok((bvid, info.aid, cid, dur))
    }

    async fn player_info(&self, track_id: &str) -> Result<Arc<Value>> {
        let (bvid, aid, cid, _) = self.resolve(track_id).await?;
        if let Some(v) = self.player_info.lock().get(&(bvid.clone(), cid)).cloned() {
            return Ok(v);
        }
        let v = self
            .client
            .get_wbi(
                &format!("{API}/x/player/wbi/v2"),
                &[
                    ("aid", aid.to_string()),
                    ("bvid", bvid.clone()),
                    ("cid", cid.to_string()),
                ],
            )
            .await?;
        let data = Arc::new(v["data"].clone());
        let mut cache = self.player_info.lock();
        if cache.len() > 32 {
            cache.clear();
            cache.shrink_to_fit();
        }
        cache.insert((bvid, cid), data.clone());
        Ok(data)
    }

    // ------------------------------------------------------------ favourites

    /// The "Mono" folder: the remembered id while it still exists, else the
    /// first created folder titled "Mono".
    async fn find_liked_folder(&self) -> Result<Option<u64>> {
        let mid = self.require_mid().await?;
        let v = self
            .client
            .get(
                &format!("{API}/x/v3/fav/folder/created/list-all"),
                &[("up_mid", mid)],
            )
            .await?;
        let list = v["data"]["list"].as_array().cloned().unwrap_or_default();
        let remembered = *self.liked_folder.lock();
        let found = remembered
            .filter(|id| list.iter().any(|f| u64_of(&f["id"]) == *id))
            .or_else(|| {
                list.iter()
                    .find(|f| f["title"].as_str() == Some(LIKED_FOLDER))
                    .map(|f| u64_of(&f["id"]))
            });
        *self.liked_folder.lock() = found;
        Ok(found)
    }

    async fn liked_folder(&self) -> Result<Option<u64>> {
        let cached = *self.liked_folder.lock();
        match cached {
            Some(id) => Ok(Some(id)),
            None => self.find_liked_folder().await,
        }
    }

    /// The "Mono" folder, created (private) on first use.
    async fn ensure_liked_folder(&self) -> Result<u64> {
        if let Some(id) = self.liked_folder().await? {
            return Ok(id);
        }
        let id = self.create_folder(LIKED_FOLDER, true).await?;
        *self.liked_folder.lock() = Some(id);
        Ok(id)
    }

    async fn create_folder(&self, title: &str, private: bool) -> Result<u64> {
        let v = self
            .client
            .post(
                &format!("{API}/x/v3/fav/folder/add"),
                &[
                    ("title", title.to_string()),
                    ("intro", String::new()),
                    ("privacy", if private { "1" } else { "0" }.to_string()),
                ],
            )
            .await?;
        let id = u64_of(&v["data"]["id"]);
        if id == 0 {
            bail!(t!("error.create_failed").into_owned());
        }
        Ok(id)
    }

    async fn folder_id(&self, playlist_id: &str) -> Result<u64> {
        if playlist_id == LIKED_ID {
            return self.ensure_liked_folder().await;
        }
        playlist_id
            .parse()
            .map_err(|_| anyhow!(t!("error.not_a_folder").into_owned()))
    }

    async fn fav_deal(&self, folder: u64, track_id: &str, add: bool) -> Result<()> {
        let (_, aid, _, _) = self.resolve(track_id).await?;
        let key = if add {
            "add_media_ids"
        } else {
            "del_media_ids"
        };
        self.client
            .post(
                &format!("{API}/x/v3/fav/resource/deal"),
                &[
                    ("rid", aid.to_string()),
                    ("type", RES_VIDEO.to_string()),
                    (key, folder.to_string()),
                    ("platform", "web".into()),
                ],
            )
            .await?;
        Ok(())
    }

    async fn folder_tracks(&self, folder: u64) -> Result<(Value, Vec<Track>)> {
        let page = |pn: u32| {
            self.client.get_owned(
                format!("{API}/x/v3/fav/resource/list"),
                vec![
                    ("media_id", folder.to_string()),
                    ("pn", pn.to_string()),
                    ("ps", FAV_PAGE.to_string()),
                    ("platform", "web".into()),
                ],
            )
        };
        let first = page(1).await?;
        let info = first["data"]["info"].clone();
        let total = u64_of(&info["media_count"]) as u32;
        let pages = total.div_ceil(FAV_PAGE).clamp(1, MAX_PAGES);
        let mut medias = vec![first["data"]["medias"].clone()];
        let rest: Vec<u32> = (2..=pages).collect();
        for chunk in rest.chunks(PARALLEL) {
            sleep(PAGE_PACE).await;
            for r in join_all(chunk.iter().map(|&pn| page(pn))).await {
                medias.push(r?["data"]["medias"].clone());
            }
        }
        let tracks = medias
            .iter()
            .flat_map(|m| m.as_array().cloned().unwrap_or_default())
            .filter(|m| u64_of(&m["type"]) == RES_VIDEO)
            .filter_map(|m| parse::video(&m))
            .collect();
        Ok((info, tracks))
    }

    /// A 合集 (`season:<id>`): its info and every video.
    async fn season(&self, season_id: &str) -> Result<(Value, Vec<Track>)> {
        let page = |pn: u32| {
            self.client.get_owned(
                format!("{API}/x/space/fav/season/list"),
                vec![
                    ("season_id", season_id.to_string()),
                    ("pn", pn.to_string()),
                    ("ps", FAV_PAGE.to_string()),
                ],
            )
        };
        let first = page(1).await?;
        let info = first["data"]["info"].clone();
        let total = u64_of(&info["media_count"]) as u32;
        let pages = total.div_ceil(FAV_PAGE).clamp(1, MAX_PAGES);
        let mut medias = vec![first["data"]["medias"].clone()];
        let rest: Vec<u32> = (2..=pages).collect();
        for chunk in rest.chunks(PARALLEL) {
            sleep(PAGE_PACE).await;
            for r in join_all(chunk.iter().map(|&pn| page(pn))).await {
                medias.push(r?["data"]["medias"].clone());
            }
        }
        let owner = info["upper"].clone();
        let tracks = medias
            .iter()
            .flat_map(|m| m.as_array().cloned().unwrap_or_default())
            .filter_map(|mut m| {
                if !m["upper"].is_object() {
                    m["upper"] = owner.clone();
                }
                parse::video(&m)
            })
            .collect();
        Ok((info, tracks))
    }

    /// A 系列 (`series:<mid>:<id>`): its name and every video.
    async fn series(&self, mid: &str, series_id: &str) -> Result<(String, Vec<Track>)> {
        let meta = self
            .client
            .get(
                &format!("{API}/x/series/series"),
                &[("series_id", series_id.to_string())],
            )
            .await
            .ok();
        let name = meta
            .as_ref()
            .and_then(|m| m["data"]["meta"]["name"].as_str())
            .unwrap_or_default()
            .to_string();
        let mut tracks = Vec::new();
        for pn in 1..=10u32 {
            let v = self
                .client
                .get(
                    &format!("{API}/x/series/archives"),
                    &[
                        ("mid", mid.to_string()),
                        ("series_id", series_id.to_string()),
                        ("only_normal", "true".into()),
                        ("sort", "desc".into()),
                        ("pn", pn.to_string()),
                        ("ps", "100".into()),
                    ],
                )
                .await?;
            let batch = parse::videos(&v["data"]["archives"]);
            let done = batch.len() < 100;
            tracks.extend(batch);
            if done {
                break;
            }
        }
        Ok((name, tracks))
    }

    fn cache_creator_name(&self, mid: &str, name: &str) {
        if mid.is_empty() || name.is_empty() {
            return;
        }
        let mut cache = self.creator_names.lock();
        if cache.len() > 64 {
            cache.clear();
            cache.shrink_to_fit();
        }
        cache.insert(mid.to_string(), name.to_string());
    }

    async fn owner_name(&self, mid: &str) -> String {
        if let Some(name) = self.creator_names.lock().get(mid).cloned() {
            return name;
        }
        let name = self
            .client
            .get(
                &format!("{API}/x/web-interface/card"),
                &[("mid", mid.to_string())],
            )
            .await
            .ok()
            .and_then(|v| v["data"]["card"]["name"].as_str().map(str::to_string))
            .unwrap_or_default();
        self.cache_creator_name(mid, &name);
        name
    }

    /// A creator's uploads, newest first. The space endpoint is guarded by
    /// risk control; the series endpoint serves the same list as a fallback.
    async fn uploads_page(&self, mid: &str, pn: u32, ps: u32) -> Result<Vec<Track>> {
        let size = ps.clamp(1, 50);
        let page = pn.max(1);
        let res = self
            .client
            .get_wbi(
                &format!("{API}/x/space/wbi/arc/search"),
                &[
                    ("mid", mid.to_string()),
                    ("ps", size.to_string()),
                    ("pn", page.to_string()),
                    ("order", "pubdate".into()),
                    ("platform", "web".into()),
                    ("web_location", "1550101".into()),
                    ("order_avoided", "true".into()),
                    ("dm_img_list", "[]".into()),
                    ("dm_img_str", "V2ViR0wgMS4wIChPcGVuR0wgRVMgMi4wIENocm9taXVtKQ".into()),
                    (
                        "dm_cover_img_str",
                        "QU5HTEUgKE5WSURJQSwgTlZJRElBIEdlRm9yY2UgUlRYIDMwNjAgKDB4MDAwMDI1MDQpIERpcmVjdDNEMTEgdnNfNV8wIHBzXzVfMCwgRDNEMTEpR29vZ2xlIEluYy4gKE5WSURJQS".into(),
                    ),
                ],
            )
            .await;
        match res {
            Ok(v) => Ok(parse::videos(&v["data"]["list"]["vlist"])),
            Err(e) => {
                log::info!("bilibili uploads via space failed ({e}), using series fallback");
                sleep(Duration::from_millis(250)).await;
                let v = self
                    .client
                    .get(
                        &format!("{API}/x/series/recArchivesByKeywords"),
                        &[
                            ("mid", mid.to_string()),
                            ("keywords", String::new()),
                            ("ps", size.to_string()),
                            ("pn", page.to_string()),
                        ],
                    )
                    .await?;
                Ok(parse::videos(&v["data"]["archives"]))
            }
        }
    }

    async fn ranking(&self, rid: u32) -> Result<Vec<Track>> {
        let v = self
            .client
            .get_wbi(
                &format!("{API}/x/web-interface/ranking/v2"),
                &[("rid", rid.to_string()), ("type", "all".into())],
            )
            .await?;
        Ok(parse::videos(&v["data"]["list"]))
    }

    async fn popular(&self, ps: u32) -> Result<Vec<Track>> {
        let v = self
            .client
            .get(
                &format!("{API}/x/web-interface/popular"),
                &[("pn", "1".into()), ("ps", ps.clamp(1, 50).to_string())],
            )
            .await?;
        Ok(parse::videos(&v["data"]["list"]))
    }

    async fn precious(&self) -> Result<Vec<Track>> {
        let v = self
            .client
            .get(&format!("{API}/x/web-interface/popular/precious"), &[])
            .await?;
        Ok(parse::videos(&v["data"]["list"]))
    }

    fn pick_audio(dash: &Value, quality: Quality) -> Option<(Value, Quality)> {
        let mut audio: Vec<Value> = dash["audio"].as_array().cloned().unwrap_or_default();
        audio.sort_by_key(|a| u64_of(&a["bandwidth"]));
        let hires = dash["flac"]["audio"].clone();
        let by_id = |id: u64| audio.iter().find(|a| u64_of(&a["id"]) == id).cloned();
        let best_lossy = || {
            by_id(AUDIO_192K)
                .or_else(|| by_id(AUDIO_132K))
                .or_else(|| audio.last().cloned())
        };
        let pick = match quality {
            Quality::Standard => by_id(AUDIO_64K).or_else(|| audio.first().cloned()),
            Quality::Higher => best_lossy(),
            Quality::Lossless | Quality::HiRes => {
                hires.is_object().then(|| hires.clone()).or_else(best_lossy)
            }
        }?;
        let got = match u64_of(&pick["id"]) {
            AUDIO_HIRES => Quality::HiRes,
            AUDIO_64K => Quality::Standard,
            _ => Quality::Higher,
        };
        Some((pick, got))
    }

    /// The main URL unless it points at a peer-to-peer edge (`mcdn`, PCDN),
    /// which often refuses or stalls; the backups are regular CDN hosts.
    fn pick_url(audio: &Value) -> Option<String> {
        let mut urls: Vec<String> = Vec::new();
        for key in ["baseUrl", "base_url"] {
            if let Some(u) = audio[key].as_str() {
                urls.push(u.to_string());
            }
        }
        for key in ["backupUrl", "backup_url"] {
            for u in audio[key].as_array().into_iter().flatten() {
                if let Some(u) = u.as_str() {
                    urls.push(u.to_string());
                }
            }
        }
        let p2p = |u: &str| u.contains(".mcdn.bilivideo") || u.contains("szbdyd.com");
        urls.iter().find(|u| !p2p(u)).or(urls.first()).cloned()
    }
}

fn deadline_ms(url: &str) -> Option<u64> {
    let q = url.split_once('?')?.1;
    q.split('&')
        .find_map(|kv| kv.strip_prefix("deadline="))
        .and_then(|s| s.parse::<u64>().ok())
        .map(|s| s.saturating_mul(1000))
}

#[async_trait]
impl MusicProvider for BilibiliProvider {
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
        serde_json::to_string(&SavedSession {
            cookies: self.client.cookies(),
            liked_folder: *self.liked_folder.lock(),
        })
        .ok()
    }

    fn import_session(&self, session: &str) {
        if let Ok(s) = serde_json::from_str::<SavedSession>(session) {
            self.client.set_cookies(s.cookies);
            *self.liked_folder.lock() = s.liked_folder;
        }
    }

    fn is_logged_in(&self) -> bool {
        self.client.is_logged_in()
    }

    fn logout(&self) {
        self.client.clear_session();
        *self.user.lock() = None;
        *self.liked_folder.lock() = None;
    }

    fn session_health(&self) -> Option<&SessionHealth> {
        Some(&self.client.health)
    }

    async fn keep_alive(&self) -> Result<()> {
        if !self.is_logged_in() {
            return Ok(());
        }
        self.current_user().await.map(|_| ())
    }

    // ---- login

    async fn login_start(&self, method: LoginMethod) -> Result<LoginChallenge> {
        if method != LoginMethod::Qr(QrVariant::App) {
            return unsupported("unsupported.login_method");
        }
        let v = self
            .client
            .get(
                &format!("{PASSPORT}/x/passport-login/web/qrcode/generate"),
                &[],
            )
            .await?;
        let key = v["data"]["qrcode_key"]
            .as_str()
            .ok_or_else(|| anyhow!("bilibili: missing qrcode_key"))?
            .to_string();
        let url = v["data"]["url"].as_str().unwrap_or_default().to_string();
        Ok(LoginChallenge::Qr {
            key,
            image: QrImage::Text(url),
        })
    }

    async fn login_poll(&self, challenge: &LoginChallenge) -> Result<LoginStatus> {
        let LoginChallenge::Qr { key, .. } = challenge else {
            return unsupported("unsupported.login_method");
        };
        let v = match self
            .client
            .get(
                &format!("{PASSPORT}/x/passport-login/web/qrcode/poll"),
                &[("qrcode_key", key.clone())],
            )
            .await
        {
            Ok(v) => v,
            Err(e) if e.downcast_ref::<client::BilibiliApiError>().is_some() => {
                return Ok(LoginStatus::Failed(e.to_string()));
            }
            Err(e) => return Err(e),
        };
        let d = &v["data"];
        let Some(code) = d["code"].as_i64() else {
            bail!("bilibili: qr poll response missing integer code");
        };
        Ok(match code {
            0 => {
                // The cookies arrive as `Set-Cookie`; the redirect URL
                // carries them too.
                if !self.is_logged_in()
                    && let Some(url) = d["url"].as_str()
                    && let Some((_, q)) = url.split_once('?')
                {
                    let mut found = BTreeMap::new();
                    for kv in q.split('&') {
                        if let Some((k, val)) = kv.split_once('=')
                            && client::SESSION_COOKIES.contains(&k)
                        {
                            found.insert(k.to_string(), val.to_string());
                        }
                    }
                    self.client.set_cookies(found);
                }
                if !self.is_logged_in() {
                    return Ok(LoginStatus::Failed(
                        t!("login.confirm_missing").into_owned(),
                    ));
                }
                self.client.health.reset();
                *self.liked_folder.lock() = None;
                LoginStatus::Confirmed
            }
            86101 => LoginStatus::Waiting,
            86090 => LoginStatus::Scanned { nickname: None },
            86038 => LoginStatus::Expired,
            c => LoginStatus::Failed(format!(
                "{c}: {}",
                d["message"].as_str().unwrap_or_default()
            )),
        })
    }

    async fn current_user(&self) -> Result<Option<UserProfile>> {
        if !self.is_logged_in() {
            return Ok(None);
        }
        let v = self
            .client
            .get(&format!("{API}/x/web-interface/nav"), &[])
            .await?;
        if !v["data"]["isLogin"].as_bool().unwrap_or(false) {
            return Err(self.client.health.expired("/x/web-interface/nav"));
        }
        let user = parse::user(&v["data"]);
        *self.user.lock() = user.clone();
        Ok(user)
    }

    // ---- browse

    async fn home(&self) -> Result<Vec<HomeSection>> {
        let (rcmd, music, knowledge) =
            futures::join!(self.radio(None), self.ranking(3), self.ranking(36),);
        let mut sections = Vec::new();
        let mut first_err = None;

        let recommended = match rcmd {
            Ok(list) if !list.is_empty() => Ok(list),
            Ok(_) | Err(_) => self.popular(18).await,
        };
        match recommended {
            Ok(mut items) if !items.is_empty() => {
                items.truncate(12);
                sections.push(HomeSection::TrackGrid {
                    title: t!("home.recommended").into_owned(),
                    items,
                });
            }
            Err(e) => first_err = Some(e),
            _ => {}
        }
        match music {
            Ok(mut items) if !items.is_empty() => {
                items.truncate(12);
                sections.push(HomeSection::TrackGrid {
                    title: t!("home.music_picks").into_owned(),
                    items,
                });
            }
            Err(e) if first_err.is_none() => first_err = Some(e),
            _ => {}
        }
        match knowledge {
            Ok(mut items) if !items.is_empty() => {
                items.truncate(12);
                sections.push(HomeSection::TrackGrid {
                    title: t!("home.knowledge_picks").into_owned(),
                    items,
                });
            }
            Err(e) if first_err.is_none() => first_err = Some(e),
            _ => {}
        }
        if sections.is_empty()
            && let Some(e) = first_err
        {
            return Err(e);
        }
        Ok(sections)
    }

    /// The recommendation feed, a new batch on every call.
    async fn home_more(&self, _page: u32) -> Result<Vec<HomeSection>> {
        Ok(vec![HomeSection::TrackGrid {
            title: t!("home.recommended").into_owned(),
            items: self.radio(None).await?,
        }])
    }

    async fn charts(&self) -> Result<Vec<ChartSummary>> {
        Ok(vec![
            ChartSummary {
                id: "ranking:3".into(),
                name: t!("charts.music").into_owned(),
                cover_url: None,
                update_hint: Some(t!("charts.update_daily").into_owned()),
                play_count: 0,
            },
            ChartSummary {
                id: "ranking:36".into(),
                name: t!("charts.knowledge").into_owned(),
                cover_url: None,
                update_hint: Some(t!("charts.update_daily").into_owned()),
                play_count: 0,
            },
            ChartSummary {
                id: "popular".into(),
                name: t!("charts.popular").into_owned(),
                cover_url: None,
                update_hint: Some(t!("charts.update_hourly").into_owned()),
                play_count: 0,
            },
            ChartSummary {
                id: "ranking:0".into(),
                name: t!("charts.all").into_owned(),
                cover_url: None,
                update_hint: Some(t!("charts.update_daily").into_owned()),
                play_count: 0,
            },
            ChartSummary {
                id: "precious".into(),
                name: t!("charts.precious").into_owned(),
                cover_url: None,
                update_hint: Some(t!("charts.update_curated").into_owned()),
                play_count: 0,
            },
        ])
    }

    async fn chart(&self, id: &str) -> Result<Chart> {
        let (name, desc, hint, tracks) = match id {
            "ranking:3" => (
                t!("charts.music").into_owned(),
                t!("charts.music_desc").into_owned(),
                t!("charts.update_daily").into_owned(),
                self.ranking(3).await?,
            ),
            "ranking:36" => (
                t!("charts.knowledge").into_owned(),
                t!("charts.knowledge_desc").into_owned(),
                t!("charts.update_daily").into_owned(),
                self.ranking(36).await?,
            ),
            "popular" => (
                t!("charts.popular").into_owned(),
                t!("charts.popular_desc").into_owned(),
                t!("charts.update_hourly").into_owned(),
                self.popular(50).await?,
            ),
            "ranking:0" => (
                t!("charts.all").into_owned(),
                t!("charts.all_desc").into_owned(),
                t!("charts.update_daily").into_owned(),
                self.ranking(0).await?,
            ),
            "precious" => (
                t!("charts.precious").into_owned(),
                t!("charts.precious_desc").into_owned(),
                t!("charts.update_curated").into_owned(),
                self.precious().await?,
            ),
            _ => bail!(t!("charts.not_found").into_owned()),
        };
        let cover_url = tracks.first().and_then(|t| t.album.cover_url.clone());
        let entries = tracks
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
                id: id.to_string(),
                name,
                cover_url,
                update_hint: Some(hint),
                play_count: 0,
            },
            description: Some(desc),
            entries,
        })
    }

    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        offset: u32,
        limit: u32,
    ) -> Result<SearchPage> {
        let search_type = match kind {
            SearchKind::Tracks => "video",
            SearchKind::Artists => "bili_user",
            SearchKind::Playlists | SearchKind::Albums => {
                return Ok(SearchPage {
                    total: 0,
                    results: SearchResults::empty(kind),
                });
            }
        };
        // Pages are fixed-size: ask for `limit`-sized pages starting at the
        // page that contains `offset`.
        let size = limit.clamp(1, 50);
        let v = self
            .client
            .get_wbi(
                &format!("{API}/x/web-interface/wbi/search/type"),
                &[
                    ("search_type", search_type.into()),
                    ("keyword", keyword.to_string()),
                    ("page", (offset / size + 1).to_string()),
                    ("page_size", size.to_string()),
                ],
            )
            .await?;
        let d = &v["data"];
        let total = u64_of(&d["numResults"]);
        Ok(SearchPage {
            total,
            results: match kind {
                SearchKind::Artists => SearchResults::Artists(parse::creators(&d["result"])),
                _ => SearchResults::Tracks(parse::videos(&d["result"])),
            },
        })
    }

    async fn hot_searches(&self) -> Result<Vec<String>> {
        let v = self
            .client
            .get_raw_retry("https://s.search.bilibili.com/main/hotword", &[])
            .await?;
        let words = v["list"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| w["keyword"].as_str().or_else(|| w["show_name"].as_str()));
        Ok(mono_core::clean_keywords(words, 10))
    }

    async fn search_suggestions(&self, keyword: &str) -> Result<Vec<String>> {
        let v = self
            .client
            .get_raw_retry(
                "https://s.search.bilibili.com/main/suggest",
                &[
                    ("term", keyword.to_string()),
                    ("main_ver", "v1".into()),
                    ("func", "suggest".into()),
                    ("suggest_type", "accurate".into()),
                    ("sub_type", "tag".into()),
                ],
            )
            .await?;
        let tags: Vec<Value> = match &v["result"]["tag"] {
            Value::Array(a) => a.clone(),
            _ => match &v {
                // Older shape: `{"0": {...}, "1": {...}}`.
                Value::Object(o) => o.values().cloned().collect(),
                _ => Vec::new(),
            },
        };
        let words = tags
            .iter()
            .filter_map(|t| t["value"].as_str().or_else(|| t["term"].as_str()))
            .map(parse::plain_text)
            .collect::<Vec<_>>();
        Ok(mono_core::clean_keywords(words, 10))
    }

    async fn playlist(&self, id: &str) -> Result<Playlist> {
        if id == LIKED_ID {
            let me = self.user.lock().clone();
            let Some(folder) = self.liked_folder().await? else {
                return Ok(Playlist {
                    summary: PlaylistSummary {
                        id: LIKED_ID.into(),
                        name: LIKED_FOLDER.into(),
                        cover_url: None,
                        play_count: 0,
                        track_count: 0,
                        creator: me,
                        is_liked: true,
                    },
                    description: None,
                    tracks: Vec::new(),
                });
            };
            let (info, tracks) = self.folder_tracks(folder).await?;
            let mut summary = parse::folder(&info, me.as_ref())
                .ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;
            summary.id = LIKED_ID.into();
            summary.is_liked = true;
            summary.track_count = tracks.len() as u64;
            return Ok(Playlist {
                summary,
                description: None,
                tracks,
            });
        }
        if let Some(season) = id.strip_prefix("season:") {
            let (info, tracks) = self.season(season).await?;
            let mut info = info;
            info["type"] = Value::from(21);
            let summary = parse::folder(&info, None)
                .ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;
            return Ok(Playlist {
                description: info["intro"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                summary,
                tracks,
            });
        }
        let folder: u64 = id
            .parse()
            .map_err(|_| anyhow!(t!("error.playlist_missing").into_owned()))?;
        let (info, tracks) = self.folder_tracks(folder).await?;
        let summary = parse::folder(&info, None)
            .ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;
        Ok(Playlist {
            description: info["intro"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            summary,
            tracks,
        })
    }

    async fn radio(&self, seed: Option<&str>) -> Result<Vec<Track>> {
        match seed {
            Some(id) => {
                let v = self
                    .client
                    .get(
                        &format!("{API}/x/web-interface/archive/related"),
                        &[("bvid", bvid_of(id).to_string())],
                    )
                    .await?;
                Ok(parse::videos(&v["data"]))
            }
            // Personal station: Bilibili's own recommendation feed.
            None => {
                let idx = {
                    let mut i = self.feed_index.lock();
                    *i += 1;
                    *i
                };
                let v = self
                    .client
                    .get_wbi(
                        &format!("{API}/x/web-interface/wbi/index/top/feed/rcmd"),
                        &[
                            ("ps", "12".into()),
                            ("fresh_type", "4".into()),
                            ("fresh_idx", idx.to_string()),
                            ("fresh_idx_1h", idx.to_string()),
                            ("brush", idx.to_string()),
                        ],
                    )
                    .await?;
                let items: Vec<Value> = v["data"]["item"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|i| i["goto"].as_str().is_none_or(|g| g == "av"))
                    .cloned()
                    .collect();
                Ok(parse::videos(&Value::Array(items)))
            }
        }
    }

    async fn user_playlists(&self, user_id: &str) -> Result<Vec<PlaylistSummary>> {
        let me = self.user.lock().clone().or_else(|| {
            self.client.cookie("DedeUserID").map(|id| UserProfile {
                id,
                nickname: String::new(),
                avatar_url: None,
            })
        });
        let mine = me.as_ref().is_some_and(|u| u.id == user_id);
        let mut created = Vec::new();
        for pn in 1..=10u32 {
            let v = self
                .client
                .get(
                    &format!("{API}/x/v3/fav/folder/created/list"),
                    &[
                        ("up_mid", user_id.to_string()),
                        ("pn", pn.to_string()),
                        ("ps", "50".into()),
                    ],
                )
                .await?;
            created.extend(v["data"]["list"].as_array().cloned().unwrap_or_default());
            if !v["data"]["has_more"].as_bool().unwrap_or(false) {
                break;
            }
        }
        let mut out = Vec::new();
        if mine {
            let liked = match self.find_liked_folder().await {
                Ok(id) => id,
                Err(e) if mono_core::is_session_expired(&e) => return Err(e),
                Err(e) => {
                    log::warn!("bilibili find_liked_folder failed: {e}");
                    let cached = *self.liked_folder.lock();
                    cached.or_else(|| {
                        created
                            .iter()
                            .find(|f| f["title"].as_str() == Some(LIKED_FOLDER))
                            .map(|f| u64_of(&f["id"]))
                            .filter(|&id| id != 0)
                    })
                }
            };
            let liked_info = liked.and_then(|id| created.iter().find(|f| u64_of(&f["id"]) == id));
            let mut summary = liked_info
                .and_then(|f| parse::folder(f, me.as_ref()))
                .unwrap_or(PlaylistSummary {
                    id: String::new(),
                    name: LIKED_FOLDER.into(),
                    cover_url: None,
                    play_count: 0,
                    track_count: 0,
                    creator: me.clone(),
                    is_liked: true,
                });
            summary.id = LIKED_ID.into();
            summary.is_liked = true;
            out.push(summary);
            created.retain(|f| Some(u64_of(&f["id"])) != liked);
        }
        out.extend(created.iter().filter_map(|f| parse::folder(f, me.as_ref())));
        if mine {
            for pn in 1..=10u32 {
                let v = self
                    .client
                    .get(
                        &format!("{API}/x/v3/fav/folder/collected/list"),
                        &[
                            ("up_mid", user_id.to_string()),
                            ("pn", pn.to_string()),
                            ("ps", "50".into()),
                            ("platform", "web".into()),
                        ],
                    )
                    .await?;
                out.extend(
                    v["data"]["list"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|f| parse::folder(f, None)),
                );
                if !v["data"]["has_more"].as_bool().unwrap_or(false) {
                    break;
                }
            }
        }
        Ok(out)
    }

    async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        if let Some(season) = id.strip_prefix("season:") {
            let (info, tracks) = self.season(season).await?;
            return Ok((
                AlbumSummary {
                    id: id.to_string(),
                    name: info["title"].as_str().unwrap_or_default().to_string(),
                    cover_url: parse::image_url(&info["cover"]),
                    artist_name: info["upper"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    track_count: tracks.len() as u64,
                },
                tracks,
            ));
        }
        if let Some(rest) = id.strip_prefix("series:") {
            let (mid, sid) = rest
                .split_once(':')
                .ok_or_else(|| anyhow!(t!("error.album_missing").into_owned()))?;
            let (series, owner) = futures::join!(self.series(mid, sid), self.owner_name(mid));
            let (name, tracks) = series?;
            let cover = tracks.first().and_then(|t| t.album.cover_url.clone());
            return Ok((
                AlbumSummary {
                    id: id.to_string(),
                    name,
                    cover_url: cover,
                    artist_name: owner,
                    track_count: tracks.len() as u64,
                },
                tracks,
            ));
        }
        let info = self.video_info(bvid_of(id)).await?;
        let album = parse::video_album(&info.view)
            .ok_or_else(|| anyhow!(t!("error.album_missing").into_owned()))?;
        Ok((album, parse::video_parts(&info.view)))
    }

    async fn artist(&self, id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        let card = self
            .client
            .get(
                &format!("{API}/x/web-interface/card"),
                &[("mid", id.to_string())],
            )
            .await?;
        let mut creator = parse::creator(&card["data"]["card"])
            .ok_or_else(|| anyhow!(t!("error.creator_missing").into_owned()))?;
        self.cache_creator_name(id, &creator.name);
        creator.album_count = u64_of(&card["data"]["archive_count"]);
        let tracks = self.uploads_page(id, 1, 50).await?;
        Ok((creator, tracks))
    }

    async fn artist_tracks(&self, id: &str, offset: u32, limit: u32) -> Result<Vec<Track>> {
        let size = limit.clamp(1, 50);
        let pn = offset / size + 1;
        self.uploads_page(id, pn, size).await
    }

    async fn artist_albums(&self, id: &str) -> Result<Vec<AlbumSummary>> {
        let (v, owner) = futures::join!(
            self.client.get_wbi_owned(
                format!("{API}/x/polymer/web-space/seasons_series_list"),
                vec![
                    ("mid", id.to_string()),
                    ("page_num", "1".into()),
                    ("page_size", "20".into()),
                ],
            ),
            self.owner_name(id)
        );
        let v = v?;
        let lists = &v["data"]["items_lists"];
        let mut out = Vec::new();
        for key in ["seasons_list", "series_list"] {
            for item in lists[key].as_array().into_iter().flatten() {
                let mut meta = item["meta"].clone();
                if meta["mid"].is_null() {
                    meta["mid"] = Value::String(id.to_string());
                }
                out.extend(parse::season_meta(&meta, &owner));
            }
        }
        Ok(out)
    }

    // ---- playback

    async fn stream(&self, track_id: &str, quality: Quality) -> Result<PlaybackRoute> {
        let (bvid, _, cid, part_ms) = self.resolve(track_id).await?;
        let v = self
            .client
            .get_wbi(
                &format!("{API}/x/player/wbi/playurl"),
                &[
                    ("bvid", bvid),
                    ("cid", cid.to_string()),
                    ("fnval", "4048".into()),
                    ("fnver", "0".into()),
                    ("fourk", "1".into()),
                    ("qn", "0".into()),
                ],
            )
            .await?;
        let dash = &v["data"]["dash"];
        let (audio, got) = Self::pick_audio(dash, quality)
            .ok_or_else(|| anyhow!(t!("error.no_audio").into_owned()))?;
        let url =
            Self::pick_url(&audio).ok_or_else(|| anyhow!(t!("error.no_audio").into_owned()))?;
        let duration_ms = u64_of(&dash["duration"]).saturating_mul(1000);
        Ok(PlaybackRoute::Stream(StreamSource {
            expires_at: deadline_ms(&url).map(|d| d.saturating_sub(60_000)),
            url,
            headers: vec![
                ("Referer".into(), REFERER.into()),
                ("User-Agent".into(), UA.into()),
            ],
            bitrate: u64_of(&audio["bandwidth"]),
            size: 0,
            format: "m4a".into(),
            trial: false,
            quality: Some(got),
            range_start_ms: None,
            range_end_ms: None,
            duration_ms: Some(if part_ms > 0 { part_ms } else { duration_ms }).filter(|d| *d > 0),
            gain_mb: None,
            ..Default::default()
        }))
    }

    async fn track_qualities(&self, track_id: &str) -> Result<Vec<Quality>> {
        let (bvid, _, cid, _) = self.resolve(track_id).await?;
        let v = self
            .client
            .get_wbi(
                &format!("{API}/x/player/wbi/playurl"),
                &[
                    ("bvid", bvid),
                    ("cid", cid.to_string()),
                    ("fnval", "4048".into()),
                    ("fnver", "0".into()),
                    ("fourk", "1".into()),
                ],
            )
            .await?;
        let dash = &v["data"]["dash"];
        let ids: Vec<u64> = dash["audio"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| u64_of(&a["id"]))
            .collect();
        let mut out = Vec::new();
        if !ids.is_empty() {
            out.push(Quality::Standard);
        }
        if ids.iter().any(|&i| i != AUDIO_64K) {
            out.push(Quality::Higher);
        }
        if dash["flac"]["audio"].is_object() {
            out.push(Quality::HiRes);
        }
        Ok(out)
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let info = self.player_info(track_id).await?;
        let subs: Vec<Value> = info["subtitle"]["subtitles"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        // Uploader subtitles before AI ones; Chinese first.
        let rank = |s: &Value| {
            let lan = s["lan"].as_str().unwrap_or_default();
            let ai = lan.starts_with("ai-") || u64_of(&s["type"]) == 1;
            let zh = lan.contains("zh");
            (ai, !zh)
        };
        let mut subs: Vec<&Value> = subs
            .iter()
            .filter(|s| s["subtitle_url"].as_str().is_some_and(|u| !u.is_empty()))
            .collect();
        subs.sort_by_key(|s| rank(s));
        let Some(sub) = subs.first() else {
            return Ok(Lyrics::default());
        };
        let url = parse::image_url(&sub["subtitle_url"]).unwrap_or_default();
        let body = self.client.get_json_plain(&url).await?;
        Ok(parse::subtitle(&body))
    }

    async fn chapters(&self, track_id: &str) -> Result<Vec<Chapter>> {
        let info = self.player_info(track_id).await?;
        Ok(parse::chapters(&info["view_points"]))
    }

    // ---- library

    fn like_key(&self, track_id: &str) -> String {
        bvid_of(track_id).to_string()
    }

    async fn liked_track_ids(&self, _user_id: &str) -> Result<Vec<String>> {
        let Some(folder) = self.liked_folder().await? else {
            return Ok(Vec::new());
        };
        let v = self
            .client
            .get(
                &format!("{API}/x/v3/fav/resource/ids"),
                &[("media_id", folder.to_string()), ("platform", "web".into())],
            )
            .await?;
        Ok(v["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| u64_of(&r["type"]) == RES_VIDEO)
            .filter_map(|r| {
                r["bvid"]
                    .as_str()
                    .or_else(|| r["bv_id"].as_str())
                    .map(str::to_string)
            })
            .collect())
    }

    async fn set_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        let folder = if liked {
            self.ensure_liked_folder().await?
        } else {
            match self.liked_folder().await? {
                Some(f) => f,
                None => return Ok(()),
            }
        };
        self.fav_deal(folder, track_id, liked).await
    }

    async fn set_playlist_subscribed(&self, playlist_id: &str, subscribed: bool) -> Result<()> {
        let action = if subscribed { "fav" } else { "unfav" };
        if let Some(season) = playlist_id.strip_prefix("season:") {
            self.client
                .post(
                    &format!("{API}/x/v3/fav/season/{action}"),
                    &[
                        ("season_id", season.to_string()),
                        ("platform", "web".into()),
                    ],
                )
                .await?;
        } else {
            self.client
                .post(
                    &format!("{API}/x/v3/fav/folder/{action}"),
                    &[("media_id", playlist_id.to_string())],
                )
                .await?;
        }
        Ok(())
    }

    async fn create_playlist(&self, name: &str) -> Result<PlaylistSummary> {
        let name = name.trim();
        if name.is_empty() {
            bail!(t!("error.playlist_name_empty").into_owned());
        }
        let id = self.create_folder(name, false).await?;
        Ok(PlaylistSummary {
            id: id.to_string(),
            name: name.to_string(),
            cover_url: None,
            play_count: 0,
            track_count: 0,
            creator: self.user.lock().clone(),
            is_liked: false,
        })
    }

    async fn add_to_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        let folder = self.folder_id(playlist_id).await?;
        self.fav_deal(folder, track_id, true).await
    }

    async fn remove_from_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        let folder = self.folder_id(playlist_id).await?;
        self.fav_deal(folder, track_id, false).await
    }

    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        let mid = self.require_mid().await?;
        let page = |pn: u32| {
            self.client.get_owned(
                format!("{API}/x/relation/followings"),
                vec![
                    ("vmid", mid.clone()),
                    ("pn", pn.to_string()),
                    ("ps", "50".into()),
                    ("order", "desc".into()),
                ],
            )
        };
        let first = page(1).await?;
        let total = u64_of(&first["data"]["total"]) as u32;
        let pages = total.div_ceil(50).clamp(1, MAX_PAGES);
        let mut out = parse::creators(&first["data"]["list"]);
        let rest: Vec<u32> = (2..=pages).collect();
        for chunk in rest.chunks(PARALLEL) {
            sleep(PAGE_PACE).await;
            for r in join_all(chunk.iter().map(|&pn| page(pn))).await {
                out.extend(parse::creators(&r?["data"]["list"]));
            }
        }
        for creator in &out {
            self.cache_creator_name(&creator.id, &creator.name);
        }
        Ok(out)
    }

    async fn set_artist_followed(&self, artist_id: &str, followed: bool) -> Result<()> {
        self.client
            .post(
                &format!("{API}/x/relation/modify"),
                &[
                    ("fid", artist_id.to_string()),
                    ("act", if followed { "1" } else { "2" }.to_string()),
                    ("re_src", "11".into()),
                ],
            )
            .await?;
        Ok(())
    }

    // ---- social

    /// How many people favourited the video (Mono's like is a favourite).
    async fn track_like_count(&self, track_id: &str) -> Result<(u64, String)> {
        let info = self.video_info(bvid_of(track_id)).await?;
        let n = u64_of(&info.view["stat"]["favorite"]);
        Ok((n, mono_core::format_compact(n)))
    }

    async fn comments(&self, track_id: &str, offset: u32, limit: u32) -> Result<CommentPage> {
        let (_, aid, _, _) = self.resolve(track_id).await?;
        let size = limit.clamp(1, 20);
        let pn = offset / size + 1;
        let page = |sort: u32, pn: u32| {
            self.client.get_owned(
                format!("{API}/x/v2/reply"),
                vec![
                    ("type", "1".into()),
                    ("oid", aid.to_string()),
                    ("sort", sort.to_string()),
                    ("pn", pn.to_string()),
                    ("ps", size.to_string()),
                ],
            )
        };
        // sort 0 = newest first, 1 = most liked.
        let (latest, hot) = if offset == 0 {
            let (a, b) = futures::join!(page(0, pn), page(1, 1));
            (a?, b.ok())
        } else {
            (page(0, pn).await?, None)
        };
        let d = &latest["data"];
        let total = u64_of(&d["page"]["count"]);
        let mut hot_list = Vec::new();
        if let Some(h) = &hot {
            // The uploader's pinned comment first.
            if let Some(top) = parse::comment(&h["data"]["upper"]["top"]) {
                hot_list.push(top);
            }
            hot_list.extend(parse::comments(&h["data"]["replies"]));
        }
        let comments = parse::comments(&d["replies"]);
        let has_more = (pn as u64) * (size as u64) < total && !comments.is_empty();
        Ok(CommentPage {
            total,
            hot: hot_list,
            comments,
            has_more,
        })
    }

    async fn set_comment_liked(&self, track_id: &str, comment_id: &str, liked: bool) -> Result<()> {
        let (_, aid, _, _) = self.resolve(track_id).await?;
        self.client
            .post(
                &format!("{API}/x/v2/reply/action"),
                &[
                    ("type", "1".into()),
                    ("oid", aid.to_string()),
                    ("rpid", comment_id.to_string()),
                    ("action", if liked { "1" } else { "0" }.to_string()),
                ],
            )
            .await?;
        Ok(())
    }

    async fn post_comment(&self, track_id: &str, content: &str) -> Result<Comment> {
        let (_, aid, _, _) = self.resolve(track_id).await?;
        let v = self
            .client
            .post(
                &format!("{API}/x/v2/reply/add"),
                &[
                    ("type", "1".into()),
                    ("oid", aid.to_string()),
                    ("message", content.to_string()),
                    ("plat", "1".into()),
                ],
            )
            .await?;
        parse::comment(&v["data"]["reply"])
            .ok_or_else(|| anyhow!(t!("error.comment_post_failed").into_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn audio_choice() {
        let dash = json!({
            "audio": [
                {"id": 30280, "bandwidth": 190000, "baseUrl": "https://xy1.mcdn.bilivideo.cn/a", "backupUrl": ["https://upos-sz-mirrorcos.bilivideo.com/a"]},
                {"id": 30216, "bandwidth": 60000, "baseUrl": "https://upos/b"},
                {"id": 30232, "bandwidth": 130000, "baseUrl": "https://upos/c"}
            ],
            "flac": {"audio": null}
        });
        let (a, q) = BilibiliProvider::pick_audio(&dash, Quality::Higher).unwrap();
        assert_eq!(u64_of(&a["id"]), 30280);
        assert_eq!(q, Quality::Higher);
        assert_eq!(
            BilibiliProvider::pick_url(&a).as_deref(),
            Some("https://upos-sz-mirrorcos.bilivideo.com/a")
        );
        let (a, q) = BilibiliProvider::pick_audio(&dash, Quality::Standard).unwrap();
        assert_eq!(u64_of(&a["id"]), 30216);
        assert_eq!(q, Quality::Standard);
        // No Hi-Res stream: the best lossy one.
        let (a, _) = BilibiliProvider::pick_audio(&dash, Quality::HiRes).unwrap();
        assert_eq!(u64_of(&a["id"]), 30280);
    }

    #[test]
    fn deadline() {
        assert_eq!(
            deadline_ms("https://x/a.m4s?e=1&deadline=1700000000&gen=x"),
            Some(1_700_000_000_000)
        );
        assert_eq!(deadline_ms("https://x/a.m4s"), None);
    }
}
