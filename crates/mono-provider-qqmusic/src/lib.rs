//! QQ Music provider.
//!
//! All requests go directly from the user's device to QQ Music's `musicu.fcg`
//! gateway using `zzcSign` and QQ/WeChat QR login credentials (no proxy).

mod login;
mod parse;
pub mod sign;

use std::collections::HashMap;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mono_core::{
    AlbumSummary, ArtistSummary, Capabilities, Capability, CommentPage, HomeSection,
    LoginChallenge, LoginMethod, LoginStatus, Lyrics, MusicProvider, PlaybackRoute, Playlist,
    PlaylistSummary, ProviderCapabilities, ProviderId, QrVariant, Quality, SearchKind, SearchPage,
    SearchResults, StreamSource, Track, UserProfile, now_ms, unsupported,
};
use parking_lot::Mutex;
use reqwest::header;
use serde_json::{Value, json};

use login::{PendingQr, QqSession};

pub(crate) const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

const LOGIN_METHODS: &[LoginMethod] = &[
    LoginMethod::Qr(QrVariant::Qq),
    LoginMethod::Qr(QrVariant::WeChat),
];
/// No red-heart counter, and comments are read-only for now.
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
    Capability::Qualities,
    Capability::Comments,
]);

#[derive(Debug, Clone, Default)]
struct TrackCacheEntry {
    song_id: Option<u64>,
    media_mid: Option<String>,
}

pub struct QqMusicProvider {
    pub(crate) http: reqwest::Client,
    pub(crate) session: Mutex<QqSession>,
    pub(crate) pending_qr: Mutex<HashMap<String, PendingQr>>,
    /// Cached `songmid -> (numeric song_id, media_mid)` populated while parsing tracks.
    track_cache: Mutex<HashMap<String, TrackCacheEntry>>,
    guid: String,
}

impl Default for QqMusicProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl QqMusicProvider {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .gzip(true)
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .expect("http client");
        let guid = format!(
            "{}",
            (rand::random::<u64>() % 9_000_000_000) + 1_000_000_000
        );
        Self {
            http,
            session: Mutex::new(QqSession::default()),
            pending_qr: Mutex::new(HashMap::new()),
            track_cache: Mutex::new(HashMap::new()),
            guid,
        }
    }

    fn cache_tracks(&self, arr: &Value) -> Vec<Track> {
        let Some(items) = arr.as_array() else {
            return Vec::new();
        };
        let mut cache = self.track_cache.lock();
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            if let Some((track, song_id, media_mid)) = parse::track_with_meta(item) {
                let entry = cache.entry(track.id().to_string()).or_default();
                if song_id.is_some() {
                    entry.song_id = song_id;
                }
                if media_mid.is_some() {
                    entry.media_mid = media_mid;
                }
                out.push(track);
            }
        }
        out
    }

    fn comm_block(&self) -> Value {
        let s = self.session.lock();
        let uin = if s.is_valid() {
            s.uin_str()
        } else {
            "0".into()
        };
        let mut comm = json!({
            "ct": "11",
            "cv": "13020508",
            "v": "13020508",
            "tmeAppID": "qqmusic",
            "QIMEI36": "8888888888888888",
            "format": "json",
            "inCharset": "utf-8",
            "outCharset": "utf-8",
            "notice": 0,
            "platform": "yqq.json",
            "needNewCode": 1,
            "uin": uin,
            "g_tk_new_20200303": 5381,
            "g_tk": 5381,
        });
        if s.is_valid()
            && let Value::Object(map) = &mut comm
        {
            map.insert("authst".into(), Value::String(s.musickey.clone()));
            map.insert("tmeLoginType".into(), Value::Number(s.login_type.into()));
            if !s.openid.is_empty() {
                map.insert("openid".into(), Value::String(s.openid.clone()));
            }
        }
        comm
    }

    /// Call `musicu.fcg` with a custom `comm` object (used by QQ / WeChat login).
    pub(crate) async fn musicu_with_comm(
        &self,
        comm: Value,
        module: &str,
        method: &str,
        param: Value,
    ) -> Result<Value> {
        let body = json!({
            "comm": comm,
            "req_0": {
                "module": module,
                "method": method,
                "param": param,
            }
        });
        let payload = body.to_string();
        let sig = sign::zzc_sign(&payload);
        let url = format!("https://u.y.qq.com/cgi-bin/musics.fcg?sign={sig}");
        let cookie = self.session.lock().cookie_header();

        let mut req = self
            .http
            .post(&url)
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://y.qq.com/")
            .header(header::ORIGIN, "https://y.qq.com")
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
            .body(payload);
        if !cookie.is_empty() {
            req = req.header(header::COOKIE, cookie);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        let v: Value = serde_json::from_str(&text)
            .with_context(|| format!("QQ音乐返回非 JSON ({status}): {}", truncate(&text)))?;
        let req0 = &v["req_0"];
        if req0.is_null() {
            bail!("QQ音乐网关响应缺少 req_0: {}", truncate(&text));
        }
        let code = req0["code"].as_i64().unwrap_or(0);
        if code != 0 {
            let msg = req0["data"]["errMsg"]
                .as_str()
                .or_else(|| req0["data"]["errtip"].as_str())
                .filter(|s| !s.is_empty());
            if let Some(m) = msg {
                bail!("QQ音乐接口错误 {code}: {m} ({module}.{method})");
            }
            bail!("QQ音乐接口错误 {code} ({module}.{method})");
        }
        Ok(req0.clone())
    }

    /// Call `musicu.fcg` with `zzcSign` and return the `req_0` response object.
    pub(crate) async fn musicu_raw(
        &self,
        module: &str,
        method: &str,
        param: Value,
    ) -> Result<Value> {
        self.musicu_with_comm(self.comm_block(), module, method, param)
            .await
    }

    /// Raw `musicu.fcg` call exposed for `examples/probe.rs`.
    #[doc(hidden)]
    pub async fn raw_musicu(&self, module: &str, method: &str, param: Value) -> Result<Value> {
        self.musicu_raw(module, method, param).await
    }

    async fn resolve_song_detail(&self, song_mid: &str) -> Result<Value> {
        let v = self
            .musicu_raw(
                "music.pf_song_detail_svr",
                "get_song_detail_yqq",
                json!({
                    "song_type": 0,
                    "song_mid": song_mid,
                }),
            )
            .await?;
        let info = &v["data"]["track_info"];
        if let Some((_, sid, mmid)) = parse::track_with_meta(info) {
            let mut cache = self.track_cache.lock();
            let entry = cache.entry(song_mid.to_string()).or_default();
            if sid.is_some() {
                entry.song_id = sid;
            }
            if mmid.is_some() {
                entry.media_mid = mmid;
            }
        }
        Ok(info.clone())
    }

    async fn song_numeric_id(&self, song_mid: &str) -> Result<u64> {
        if let Some(id) = self
            .track_cache
            .lock()
            .get(song_mid)
            .and_then(|e| e.song_id)
        {
            return Ok(id);
        }
        let info = self.resolve_song_detail(song_mid).await?;
        let id = parse::num_u64(&info["id"]);
        if id == 0 {
            bail!("无法获取歌曲数字 ID ({song_mid})");
        }
        Ok(id)
    }

    async fn song_media_mid(&self, song_mid: &str) -> String {
        if let Some(m) = self
            .track_cache
            .lock()
            .get(song_mid)
            .and_then(|e| e.media_mid.clone())
        {
            return m;
        }
        if let Ok(info) = self.resolve_song_detail(song_mid).await
            && let Some(m) = info["file"]["media_mid"].as_str().filter(|s| !s.is_empty())
        {
            return m.to_string();
        }
        song_mid.to_string()
    }

    async fn request_vkey(
        &self,
        song_mid: &str,
        filename: Option<&str>,
    ) -> Result<(String, Option<String>, Option<u64>)> {
        let uin = {
            let s = self.session.lock();
            if s.is_valid() {
                s.uin_str()
            } else {
                "0".into()
            }
        };
        let mut param = json!({
            "guid": self.guid,
            "songmid": [song_mid],
            "songtype": [0],
            "uin": uin,
            "loginflag": 1,
            "platform": "20",
        });
        if let Some(fname) = filename
            && let Value::Object(map) = &mut param
        {
            map.insert("filename".into(), json!([fname]));
        }
        let v = self
            .musicu_raw("music.vkey.GetVkey", "UrlGetVkey", param)
            .await?;
        let data = &v["data"];
        let sip = data["sip"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("https://isure.stream.qqmusic.qq.com/");
        let info = &data["midurlinfo"][0];
        let purl = info["purl"].as_str().unwrap_or("").trim();
        let wifiurl = info["wifiurl"].as_str().unwrap_or("").trim();
        let opi30s = info["opi30surl"].as_str().unwrap_or("").trim();
        let path = if !purl.is_empty() {
            purl
        } else if !wifiurl.is_empty() {
            wifiurl
        } else {
            opi30s
        };
        if path.is_empty() {
            return Ok((String::new(), None, None));
        }
        let full = if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{sip}{path}")
        };
        let returned_file = info["filename"].as_str().map(str::to_string);
        // `expiration`: seconds the vkey stays valid.
        let expires_at = data["expiration"]
            .as_u64()
            .filter(|&s| s > 0)
            .map(|s| now_ms() + s * 1000);
        Ok((full, returned_file, expires_at))
    }

    fn require_login(&self) -> Result<QqSession> {
        let s = self.session.lock().clone();
        if !s.is_valid() {
            bail!("请先登录 QQ 音乐");
        }
        Ok(s)
    }
}

fn truncate(s: &str) -> String {
    s.chars().take(200).collect()
}

fn quality_candidates(requested: Quality) -> &'static [(Quality, &'static str, &'static str, u64)] {
    // (Quality, file prefix, extension, nominal bitrate)
    const ALL: &[(Quality, &str, &str, u64)] = &[
        (Quality::HiRes, "RS01", "flac", 1_900_000),
        (Quality::Lossless, "F000", "flac", 950_000),
        (Quality::Higher, "M800", "mp3", 320_000),
        (Quality::Standard, "M500", "mp3", 128_000),
        (Quality::Standard, "C400", "m4a", 96_000),
    ];
    match requested {
        Quality::HiRes => ALL,
        Quality::Lossless => &ALL[1..],
        Quality::Higher => &ALL[2..],
        Quality::Standard => &ALL[3..],
    }
}

fn stream_headers() -> Vec<(String, String)> {
    vec![
        ("Referer".into(), "https://y.qq.com/".into()),
        ("User-Agent".into(), WEB_UA.into()),
    ]
}

#[async_trait]
impl MusicProvider for QqMusicProvider {
    fn id(&self) -> ProviderId {
        ProviderId::QqMusic
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            requires_login: true,
            login_methods: LOGIN_METHODS,
            features: FEATURES,
        }
    }

    fn export_session(&self) -> Option<String> {
        let s = self.session.lock();
        s.is_valid()
            .then(|| serde_json::to_string(&*s).ok())
            .flatten()
    }

    fn import_session(&self, session: &str) {
        if let Ok(parsed) = serde_json::from_str::<QqSession>(session)
            && parsed.is_valid()
        {
            *self.session.lock() = parsed;
        }
    }

    fn is_logged_in(&self) -> bool {
        self.session.lock().is_valid()
    }

    fn logout(&self) {
        *self.session.lock() = QqSession::default();
        self.pending_qr.lock().clear();
    }

    async fn login_start(&self, method: LoginMethod) -> Result<LoginChallenge> {
        match method {
            LoginMethod::Qr(QrVariant::WeChat) => self.create_wechat_qr().await,
            LoginMethod::Qr(QrVariant::Qq | QrVariant::App) => self.create_qq_qr().await,
            LoginMethod::OAuthPkce => unsupported("该登录方式"),
        }
    }

    async fn login_poll(&self, challenge: &LoginChallenge) -> Result<LoginStatus> {
        match challenge {
            LoginChallenge::Qr { key, .. } => self.check_qr(key).await,
            LoginChallenge::OAuth { .. } => unsupported("该登录方式"),
        }
    }

    async fn current_user(&self) -> Result<Option<UserProfile>> {
        if !self.is_logged_in() {
            return Ok(None);
        }
        self.refresh_if_needed().await;
        let s = self.session.lock().clone();
        // Verify & hydrate nickname/avatar via Homepage/UserInfo service.
        let mut nickname = s.nickname.clone();
        let mut avatar_url = s.avatar_url.clone();
        let mut uid = if !s.encrypt_uin.is_empty() {
            s.encrypt_uin.clone()
        } else {
            s.uin_str()
        };

        if let Ok(v) = self
            .musicu_raw(
                "music.UserInfo.userInfoServer",
                "GetLoginUserInfo",
                json!({}),
            )
            .await
        {
            let d = &v["data"];
            if let Some(n) = d["nick"].as_str().filter(|x| !x.is_empty()) {
                nickname = n.to_string();
            }
            if let Some(a) =
                parse::https_url(&d["headurl"]).or_else(|| parse::https_url(&d["headimgurl"]))
            {
                avatar_url = Some(a);
            }
            if let Some(euin) = d["encrypt_uin"]
                .as_str()
                .or_else(|| d["euin"].as_str())
                .filter(|x| !x.is_empty())
            {
                uid = euin.to_string();
                self.session.lock().encrypt_uin = euin.to_string();
            }
            let mut guard = self.session.lock();
            if !nickname.is_empty() {
                guard.nickname = nickname.clone();
            }
            if avatar_url.is_some() {
                guard.avatar_url = avatar_url.clone();
            }
        }

        if nickname.is_empty() {
            nickname = format!("QQ用户 {}", s.uin_str());
        }
        Ok(Some(UserProfile {
            id: uid,
            nickname,
            avatar_url,
        }))
    }

    async fn home(&self) -> Result<Vec<HomeSection>> {
        let mut sections = Vec::new();
        if self.is_logged_in() {
            sections.push(HomeSection::DailyHero {
                title: "每日推荐".into(),
                subtitle: "QQ 音乐每日 30 首，为你精选".into(),
            });
        }
        let v = self
            .musicu_raw(
                "music.playlist.PlaylistSquare",
                "GetRecommendFeed",
                json!({
                    "From": 0,
                    "Size": 30,
                }),
            )
            .await;

        let mut items: Vec<PlaylistSummary> = match v {
            Ok(v) => v["data"]["List"]
                .as_array()
                .or_else(|| v["data"]["v_item"].as_array())
                .or_else(|| v["data"]["list"].as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let obj = if item["Playlist"]["basic"].is_object() {
                                &item["Playlist"]["basic"]
                            } else if item["basic"].is_object() {
                                &item["basic"]
                            } else {
                                item
                            };
                            parse::playlist_summary(obj)
                        })
                        .collect()
                })
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };

        // Fallback to playlist plaza hot list if RecommendFeed returns empty.
        if items.is_empty()
            && let Ok(v) = self
                .musicu_raw(
                    "playlist.PlayListPlazaServer",
                    "get_playlist_by_category",
                    json!({
                        "id": 3317,
                        "curPage": 1,
                        "size": 30,
                        "order": 5,
                        "titleid": 3317,
                    }),
                )
                .await
            && let Some(arr) = v["data"]["v_playlist"].as_array()
        {
            items = arr.iter().filter_map(parse::playlist_summary).collect();
        }

        sections.push(HomeSection::PlaylistGrid {
            title: "推荐歌单".into(),
            items,
        });
        Ok(sections)
    }

    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        self.require_login()?;
        // Try the modern RecommendFeed daily-30 module.
        if let Ok(v) = self
            .musicu_raw(
                "music.recommend.RecommendFeed",
                "get_recommend_feed",
                json!({
                    "direction": 0,
                    "page": 1,
                    "v_cache": [],
                    "v_uniq": [],
                    "s_num": 0,
                }),
            )
            .await
        {
            // Locate the daily 30 playlist / song card in the feed.
            if let Some(cards) = v["data"]["v_card"].as_array() {
                for card in cards {
                    if let Some(songs) = card["v_song"].as_array()
                        && !songs.is_empty()
                    {
                        let parsed = self.cache_tracks(&Value::Array(songs.clone()));
                        if !parsed.is_empty() {
                            return Ok(parsed);
                        }
                    }
                    // Some accounts get a daily playlist tid on the card.
                    if let Some(tid) = parse::id_str(&card["id"])
                        && card["title"].as_str().is_some_and(|t| t.contains("每日"))
                        && let Ok(pl) = self.playlist(&tid).await
                        && !pl.tracks.is_empty()
                    {
                        return Ok(pl.tracks);
                    }
                }
            }
        }
        // Fallback: guess-you-like radio tracks.
        let v = self
            .musicu_raw(
                "music.radio.RadioSvr",
                "GetRadioSongs",
                json!({ "id": 99, "num": 30, "firstplay": 1 }),
            )
            .await?;
        Ok(self.cache_tracks(&v["data"]["tracks"]))
    }

    async fn user_playlists(&self, _user_id: &str) -> Result<Vec<PlaylistSummary>> {
        let s = self.require_login()?;
        let mut out = Vec::new();
        let owner = UserProfile {
            id: if !s.encrypt_uin.is_empty() {
                s.encrypt_uin.clone()
            } else {
                s.uin_str()
            },
            nickname: s.nickname.clone(),
            avatar_url: s.avatar_url.clone(),
        };

        // 1. Created playlists (includes dirid 201 = 我喜欢).
        if let Ok(v) = self
            .musicu_raw(
                "music.musicasset.PlaylistBaseRead",
                "GetPlaylistByUin",
                json!({ "uin": s.uin_str() }),
            )
            .await
            && let Some(arr) = v["data"]["v_playlist"].as_array()
        {
            for item in arr {
                if let Some(mut pl) = parse::playlist_summary(item) {
                    if pl.creator.is_none() {
                        pl.creator = Some(owner.clone());
                    }
                    out.push(pl);
                }
            }
        }

        // Legacy fallback for created playlists if GetPlaylistByUin returned empty.
        if out.is_empty() {
            let url = format!(
                "https://c6.y.qq.com/rsc/fcgi-bin/fcg_user_created_diss?hostuin={}&sin=0&size=200&format=json&inCharset=utf8&outCharset=utf-8",
                s.uin_str()
            );
            if let Ok(resp) = self
                .http
                .get(&url)
                .header(header::USER_AGENT, WEB_UA)
                .header(header::REFERER, "https://y.qq.com/")
                .header(header::COOKIE, s.cookie_header())
                .send()
                .await
                && let Ok(v) = resp.json::<Value>().await
                && let Some(arr) = v["data"]["disslist"].as_array()
            {
                for item in arr {
                    if let Some(mut pl) = parse::playlist_summary(item) {
                        pl.creator = Some(owner.clone());
                        out.push(pl);
                    }
                }
            }
        }

        // 2. Subscribed / collected playlists.
        let euin = if !s.encrypt_uin.is_empty() {
            s.encrypt_uin.clone()
        } else {
            s.uin_str()
        };
        if let Ok(v) = self
            .musicu_raw(
                "music.musicasset.PlaylistFavRead",
                "GetFavPlaylist",
                json!({
                    "uin": euin,
                    "start": 0,
                    "num": 200,
                }),
            )
            .await
            && let Some(arr) = v["data"]["v_playlist"].as_array()
        {
            for item in arr {
                if let Some(mut pl) = parse::playlist_summary(item) {
                    pl.is_liked = false;
                    if !out.iter().any(|existing| existing.id == pl.id) {
                        out.push(pl);
                    }
                }
            }
        }

        Ok(out)
    }

    async fn playlist(&self, id: &str) -> Result<Playlist> {
        let disstid: u64 = id.parse().unwrap_or(0);
        let v = self
            .musicu_raw(
                "music.srfDissInfo.aiDissInfo",
                "uniform_get_Dissinfo",
                json!({
                    "disstid": disstid,
                    "userinfo": 1,
                    "tag": 1,
                    "orderlist": 1,
                    "song_begin": 0,
                    "song_num": 500,
                    "onlysonglist": 0,
                    "enc_host_uin": "",
                }),
            )
            .await?;
        let data = &v["data"];
        let dir = &data["dirinfo"];
        let summary = PlaylistSummary {
            id: id.to_string(),
            name: dir["title"].as_str().unwrap_or("歌单").to_string(),
            cover_url: parse::https_url(&dir["picurl"]).or_else(|| parse::https_url(&dir["pic"])),
            play_count: parse::num_u64(&dir["listennum"]),
            track_count: parse::num_u64(&dir["songnum"]),
            creator: dir["creator"]["nick"].as_str().map(|nick| UserProfile {
                id: parse::id_str(&dir["creator"]["encrypt_uin"]).unwrap_or_default(),
                nickname: nick.to_string(),
                avatar_url: parse::https_url(&dir["creator"]["headpic"]),
            }),
            is_liked: parse::num_u64(&dir["dirid"]) == 201,
        };
        let tracks = self.cache_tracks(&data["songlist"]);
        Ok(Playlist {
            summary,
            description: dir["desc"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string),
            tracks,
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
            SearchKind::Tracks => 0,
            SearchKind::Artists => 1,
            SearchKind::Albums => 2,
            SearchKind::Playlists => 3,
        };
        let page_num = (offset / limit.max(1)) + 1;
        let v = self
            .musicu_raw(
                "music.search.SearchCgiService",
                "DoSearchForQQMusicLite",
                json!({
                    "query": keyword,
                    "page_num": page_num,
                    "num_per_page": limit.min(60),
                    "search_type": search_type,
                    "grp": 1,
                }),
            )
            .await?;
        let body = &v["data"]["body"];
        let total = parse::num_u64(&v["data"]["meta"]["sum"]);

        Ok(match kind {
            SearchKind::Tracks => {
                let arr = if body["item_song"].is_array() {
                    &body["item_song"]
                } else {
                    &body["song"]["list"]
                };
                SearchPage {
                    total,
                    results: SearchResults::Tracks(self.cache_tracks(arr)),
                }
            }
            SearchKind::Playlists => {
                let list = body["item_songlist"]
                    .as_array()
                    .or_else(|| body["songlist"]["list"].as_array())
                    .map(|a| a.iter().filter_map(parse::playlist_summary).collect())
                    .unwrap_or_default();
                SearchPage {
                    total,
                    results: SearchResults::Playlists(list),
                }
            }
            SearchKind::Albums => {
                let list = body["item_album"]
                    .as_array()
                    .or_else(|| body["album"]["list"].as_array())
                    .map(|a| a.iter().filter_map(parse::album_summary).collect())
                    .unwrap_or_default();
                SearchPage {
                    total,
                    results: SearchResults::Albums(list),
                }
            }
            SearchKind::Artists => {
                let list = body["singer"]
                    .as_array()
                    .or_else(|| body["singer"]["list"].as_array())
                    .map(|a| a.iter().filter_map(parse::artist_summary).collect())
                    .unwrap_or_default();
                SearchPage {
                    total,
                    results: SearchResults::Artists(list),
                }
            }
        })
    }

    async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        let detail = self
            .musicu_raw(
                "music.musichallAlbum.AlbumInfoServer",
                "GetAlbumDetail",
                json!({ "albumMid": id }),
            )
            .await?;
        let songs_resp = self
            .musicu_raw(
                "music.musichallAlbum.AlbumSongList",
                "GetAlbumSongList",
                json!({ "albumMid": id, "begin": 0, "num": 200, "order": 2 }),
            )
            .await?;

        let basic = &detail["data"]["basicInfo"];
        let tracks = self.cache_tracks(&songs_resp["data"]["songList"]);
        let artist_name = detail["data"]["singer"]["singerList"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s["name"].as_str())
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .filter(|s| !s.is_empty())
            .or_else(|| tracks.first().map(|t| t.artist_names()))
            .unwrap_or_default();
        let name = basic["albumName"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| tracks.first().map(|t| t.album.name.as_str()))
            .unwrap_or("专辑")
            .to_string();
        let album = AlbumSummary {
            id: id.to_string(),
            name,
            cover_url: parse::album_cover(id),
            artist_name,
            track_count: tracks.len() as u64,
        };
        Ok((album, tracks))
    }

    async fn artist(&self, id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        let songs_resp = self
            .musicu_raw(
                "musichall.song_list_server",
                "GetSingerSongList",
                json!({
                    "singerMid": id,
                    "order": 1,
                    "begin": 0,
                    "number": 50,
                }),
            )
            .await?;
        let tracks = self.cache_tracks(&songs_resp["data"]["songList"]);

        let mut name = tracks
            .iter()
            .flat_map(|t| t.artists.iter())
            .find(|a| a.id == id)
            .map(|a| a.name.clone())
            .unwrap_or_default();
        let mut album_count = 0u64;

        if let Ok(info) = self
            .musicu_raw(
                "music.web_singer_info_svr",
                "get_singer_detail_info",
                json!({ "singermid": id, "sin": 0, "num": 1 }),
            )
            .await
        {
            let d = &info["data"];
            if let Some(n) = d["singer_info"]["name"].as_str().filter(|s| !s.is_empty()) {
                name = n.to_string();
            }
            album_count = parse::num_u64(&d["total_album"]);
        }
        if name.is_empty() {
            name = "歌手".into();
        }
        let artist = ArtistSummary {
            id: id.to_string(),
            name,
            avatar_url: parse::singer_avatar(id),
            album_count,
            description: None,
        };
        Ok((artist, tracks))
    }

    async fn artist_albums(&self, id: &str) -> Result<Vec<AlbumSummary>> {
        let v = self
            .musicu_raw(
                "music.musichallAlbum.AlbumListServer",
                "GetAlbumList",
                json!({
                    "singerMid": id,
                    "begin": 0,
                    "num": 60,
                    "order": 0,
                }),
            )
            .await?;
        let list = v["data"]["albumList"]
            .as_array()
            .map(|a| a.iter().filter_map(parse::album_summary).collect())
            .unwrap_or_default();
        Ok(list)
    }

    async fn stream(&self, track_id: &str, quality: Quality) -> Result<PlaybackRoute> {
        let media_mid = self.song_media_mid(track_id).await;

        // Walk down from requested quality until the account returns a playable URL.
        for &(q, prefix, ext, bitrate) in quality_candidates(quality) {
            let fname = format!("{prefix}{media_mid}.{ext}");
            if let Ok((url, returned, expires_at)) = self.request_vkey(track_id, Some(&fname)).await
                && !url.is_empty()
            {
                let trial = returned
                    .as_deref()
                    .is_some_and(|f| f.starts_with("RS02") || f.contains("_trial"))
                    || url.contains("RS02");
                return Ok(PlaybackRoute::Stream(StreamSource {
                    url,
                    expires_at,
                    bitrate,
                    size: 0,
                    format: ext.to_string(),
                    trial,
                    quality: Some(q),
                    headers: stream_headers(),
                    range_start_ms: None,
                    range_end_ms: None,
                }));
            }
        }

        // Last-resort: let QQ Music pick default/trial URL without forcing filename.
        if let Ok((url, returned, expires_at)) = self.request_vkey(track_id, None).await
            && !url.is_empty()
        {
            let ext = returned
                .as_deref()
                .and_then(|f| f.rsplit('.').next())
                .unwrap_or("m4a")
                .to_ascii_lowercase();
            let trial = returned.as_deref().is_some_and(|f| f.starts_with("RS02"));
            return Ok(PlaybackRoute::Stream(StreamSource {
                url,
                expires_at,
                bitrate: 128_000,
                size: 0,
                format: ext,
                trial,
                quality: Some(Quality::Standard),
                headers: stream_headers(),
                range_start_ms: None,
                range_end_ms: None,
            }));
        }

        if !self.is_logged_in() {
            bail!("QQ 音乐需要登录后才能播放，请在设置页扫码登录");
        }
        bail!("该歌曲暂无可用音源（可能需要 QQ 音乐绿钻会员或无版权）")
    }

    async fn track_qualities(&self, track_id: &str) -> Result<Vec<Quality>> {
        let info = self.resolve_song_detail(track_id).await?;
        Ok(parse::file_qualities(&info["file"]))
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let v = self
            .musicu_raw(
                "music.musichallSong.PlayLyricInfo",
                "GetPlayLyricInfo",
                json!({
                    "songMID": track_id,
                    "crypt": 0,
                    "lrc_t": 0,
                    "roma": 0,
                    "trans": 1,
                    "trans_t": 0,
                }),
            )
            .await?;
        let d = &v["data"];
        let decode_b64 = |field: &Value| -> Option<String> {
            let s = field.as_str()?.trim();
            if s.is_empty() {
                return None;
            }
            if let Ok(bytes) = STANDARD.decode(s)
                && let Ok(text) = String::from_utf8(bytes)
            {
                return Some(text);
            }
            Some(s.to_string())
        };
        let lrc = decode_b64(&d["lyric"]).unwrap_or_default();
        let tr = decode_b64(&d["trans"]).filter(|s| !s.trim().is_empty());
        Ok(Lyrics::from_lrc(&lrc, tr.as_deref()))
    }

    async fn liked_track_ids(&self, _user_id: &str) -> Result<Vec<String>> {
        let s = self.require_login()?;
        let euin = if !s.encrypt_uin.is_empty() {
            s.encrypt_uin.clone()
        } else {
            s.uin_str()
        };
        // Find the user's "我喜欢" playlist (dirid 201) and collect its song mids.
        if let Ok(pls) = self.user_playlists(&euin).await
            && let Some(liked_pl) = pls.into_iter().find(|p| p.is_liked)
            && let Ok(pl) = self.playlist(&liked_pl.id).await
        {
            return Ok(pl.tracks.into_iter().map(|t| t.key.id).collect());
        }
        Ok(Vec::new())
    }

    async fn set_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        self.require_login()?;
        let song_id = self.song_numeric_id(track_id).await?;
        let method = if liked { "AddSonglist" } else { "DelSonglist" };
        self.musicu_raw(
            "music.musicasset.PlaylistDetailWrite",
            method,
            json!({
                "dirId": 201,
                "v_songInfo": [{
                    "songType": 0,
                    "songId": song_id,
                }],
            }),
        )
        .await?;
        Ok(())
    }

    async fn set_playlist_subscribed(&self, playlist_id: &str, subscribed: bool) -> Result<()> {
        self.require_login()?;
        let tid: u64 = playlist_id.parse().unwrap_or(0);
        let method = if subscribed {
            "AddFavPlaylist"
        } else {
            "DelFavPlaylist"
        };
        self.musicu_raw(
            "music.musicasset.PlaylistFavWrite",
            method,
            json!({ "v_tid": [tid] }),
        )
        .await?;
        Ok(())
    }

    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        let s = self.require_login()?;
        let euin = if !s.encrypt_uin.is_empty() {
            s.encrypt_uin.clone()
        } else {
            s.uin_str()
        };
        let v = self
            .musicu_raw(
                "music.musicasset.AlbumFavRead",
                "GetFavAlbum",
                json!({
                    "uin": euin,
                    "start": 0,
                    "num": 200,
                }),
            )
            .await?;
        let list = v["data"]["v_album"]
            .as_array()
            .or_else(|| v["data"]["list"].as_array())
            .map(|a| a.iter().filter_map(parse::album_summary).collect())
            .unwrap_or_default();
        Ok(list)
    }

    async fn set_album_saved(&self, album_id: &str, saved: bool) -> Result<()> {
        self.require_login()?;
        let method = if saved { "AddFavAlbum" } else { "DelFavAlbum" };
        self.musicu_raw(
            "music.musicasset.AlbumFavWrite",
            method,
            json!({ "v_albumMid": [album_id] }),
        )
        .await?;
        Ok(())
    }

    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        let s = self.require_login()?;
        let euin = if !s.encrypt_uin.is_empty() {
            s.encrypt_uin.clone()
        } else {
            s.uin_str()
        };
        let v = self
            .musicu_raw(
                "music.concern.RelationList",
                "GetFollowSingerList",
                json!({
                    "From": 0,
                    "Size": 200,
                    "HostUin": euin,
                }),
            )
            .await?;
        let list = v["data"]["List"]
            .as_array()
            .or_else(|| v["data"]["list"].as_array())
            .map(|a| a.iter().filter_map(parse::artist_summary).collect())
            .unwrap_or_default();
        Ok(list)
    }

    async fn set_artist_followed(&self, artist_id: &str, followed: bool) -> Result<()> {
        self.require_login()?;
        let method = if followed {
            "FollowSinger"
        } else {
            "UnfollowSinger"
        };
        self.musicu_raw(
            "music.concern.RelationEdit",
            method,
            json!({ "SingerMid": artist_id }),
        )
        .await?;
        Ok(())
    }

    async fn comments(&self, track_id: &str, offset: u32, limit: u32) -> Result<CommentPage> {
        let song_id = self.song_numeric_id(track_id).await?;
        let page_num = offset / limit.max(1);
        let latest = self
            .musicu_raw(
                "music.globalComment.CommentRead",
                "GetNewCommentList",
                json!({
                    "BizType": 1,
                    "BizId": song_id.to_string(),
                    "LastCommentSeqNo": "",
                    "PageSize": limit.min(30),
                    "PageNum": page_num,
                    "FromCommentId": "",
                    "WithHot": 1,
                    "PicEnable": 1,
                }),
            )
            .await?;
        let latest_list = &latest["data"]["CommentList"];
        let total = parse::num_u64(&latest["data"]["TotalCmNum"])
            .max(parse::num_u64(&latest_list["Total"]));
        let comments = parse::comments(&latest_list["Comments"]);
        let has_more = (offset as u64 + comments.len() as u64) < total && !comments.is_empty();

        let hot = if offset == 0 {
            if let Ok(hot_resp) = self
                .musicu_raw(
                    "music.globalComment.CommentRead",
                    "GetHotCommentList",
                    json!({
                        "BizType": 1,
                        "BizId": song_id.to_string(),
                        "LastCommentSeqNo": "",
                        "PageSize": 15,
                        "PageNum": 0,
                        "HotType": 1,
                        "WithAirborne": 1,
                        "PicEnable": 1,
                    }),
                )
                .await
            {
                parse::comments(&hot_resp["data"]["CommentList"]["Comments"])
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        Ok(CommentPage {
            total,
            hot,
            comments,
            has_more,
        })
    }
}
