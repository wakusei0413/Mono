//! QQ Music provider.
//!
//! All requests go directly from the user's device to QQ Music's `musicu.fcg`
//! gateway using `zzcSign` and QQ/WeChat QR login credentials (no proxy).

mod login;
mod parse;
mod qrc;
pub mod sign;
rust_i18n::i18n!("locales", fallback = "en");

/// The platform's key and its `plugin.json`.
pub const ID: mono_core::ProviderId = mono_core::ProviderId::from_static("qqmusic");
pub const MANIFEST: &str = include_str!("../plugin.json");

use rust_i18n::t;

use std::collections::HashMap;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mono_core::{
    AlbumSummary, ArtistSummary, Capabilities, Capability, Chart, ChartEntry, ChartSummary,
    Comment, CommentPage, Credentials, HomeSection, LoginChallenge, LoginMethod, LoginStatus,
    Lyrics, MusicProvider, PlaybackRoute, Playlist, PlaylistSummary, ProviderCapabilities,
    ProviderId, QrVariant, Quality, SearchKind, SearchPage, SearchResults, SessionHealth,
    StreamSource, Track, UserProfile, now_ms, unsupported,
};
use parking_lot::Mutex;
use reqwest::header;
use serde_json::{Value, json};

use login::{PendingQr, QqSession};

pub(crate) const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

const LOGIN_METHODS: &[LoginMethod] = &[
    LoginMethod::SmsCode,
    LoginMethod::Qr(QrVariant::Qq),
    LoginMethod::Qr(QrVariant::WeChat),
];
/// No red-heart counter.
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
    Capability::CommentWrite,
    Capability::PlaylistWrite,
    Capability::Radio,
    Capability::Charts,
]);

/// `data.code` of a comment write, which can fail even when `req_0.code` is 0.
fn comment_write_code(v: &Value) -> i64 {
    v["data"]["code"]
        .as_i64()
        .or_else(|| v["data"]["Code"].as_i64())
        .or_else(|| v["data"]["ret"].as_i64())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default)]
struct TrackCacheEntry {
    song_id: Option<u64>,
    media_mid: Option<String>,
    /// ReplayGain-style (gain dB, peak) from the song's `volume`.
    gain: Option<(f32, Option<f32>)>,
}

pub struct QqMusicProvider {
    pub(crate) http: reqwest::Client,
    pub(crate) session: Mutex<QqSession>,
    pub(crate) pending_qr: Mutex<HashMap<String, PendingQr>>,
    /// Cached `songmid -> (numeric song_id, media_mid)` populated while parsing tracks.
    track_cache: Mutex<HashMap<String, TrackCacheEntry>>,
    /// Cached `track_id -> LastCommentSeqNo` for infinite-scroll pagination.
    comment_cursors: Mutex<HashMap<String, String>>,
    /// Cached `tid (disstid) -> user dirId` needed by `PlaylistDetailWrite`.
    playlist_dir_ids: Mutex<HashMap<String, u64>>,
    guid: String,
    pub(crate) refresh_lock: tokio::sync::Mutex<()>,
    pub(crate) health: SessionHealth,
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
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(std::time::Duration::from_secs(30))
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
            comment_cursors: Mutex::new(HashMap::new()),
            playlist_dir_ids: Mutex::new(HashMap::new()),
            guid,
            refresh_lock: tokio::sync::Mutex::new(()),
            health: SessionHealth::default(),
        }
    }

    fn cache_tracks(&self, arr: &Value) -> Vec<Track> {
        let Some(items) = arr.as_array() else {
            return Vec::new();
        };
        let mut cache = self.track_cache.lock();
        if cache.len() > 2000 {
            cache.clear();
            cache.shrink_to_fit();
        }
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
                if let Some(g) = parse::volume_gain(item) {
                    entry.gain = Some(g);
                }
                out.push(track);
            }
        }
        out
    }

    pub(crate) fn comm_block(&self) -> Value {
        let s = self.session.lock();
        let (uin, gtk) = if s.is_valid() {
            (s.uin_str(), sign::g_tk(&s.musickey))
        } else {
            ("0".into(), 5381)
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
            "g_tk_new_20200303": gtk,
            "g_tk": gtk,
        });
        if s.is_valid()
            && let Value::Object(map) = &mut comm
        {
            map.insert("authst".into(), Value::String(s.musickey.clone()));
            map.insert(
                "tmeLoginType".into(),
                Value::Number(s.effective_login_type().into()),
            );
            if !s.openid.is_empty() {
                map.insert("openid".into(), Value::String(s.openid.clone()));
            }
        }
        comm
    }

    fn vkey_comm_block(&self) -> Value {
        let s = self.session.lock();
        let uin = if s.is_valid() {
            s.uin_str()
        } else {
            "0".into()
        };
        // `UrlGetVkey` rejects fake QIMEI36 / string ct with 104009; use clean web comm.
        let mut c = json!({
            "uin": uin,
            "format": "json",
            "ct": 24,
            "cv": 0,
        });
        if s.is_valid()
            && let Value::Object(map) = &mut c
        {
            map.insert("authst".into(), Value::String(s.musickey.clone()));
            map.insert(
                "tmeLoginType".into(),
                Value::Number(s.effective_login_type().into()),
            );
            if !s.openid.is_empty() {
                map.insert("openid".into(), Value::String(s.openid.clone()));
            }
        }
        c
    }

    fn check_musicu_code(req0: Value, module: &str, method: &str) -> Result<Value> {
        let code = req0["code"].as_i64().unwrap_or(0);
        if code != 0 {
            let msg = req0["data"]["errMsg"]
                .as_str()
                .or_else(|| req0["data"]["errtip"].as_str())
                .filter(|s| !s.is_empty());
            if let Some(m) = msg {
                bail!(
                    t!(
                        "error.api",
                        code = code,
                        msg = m,
                        module = module,
                        method = method
                    )
                    .into_owned()
                );
            }
            bail!(
                t!(
                    "error.api_code",
                    code = code,
                    module = module,
                    method = method
                )
                .into_owned()
            );
        }
        Ok(req0)
    }

    /// Call `musicu.fcg` with a custom `comm` object (used by QQ / WeChat login).
    pub(crate) async fn musicu_with_comm(
        &self,
        comm: Value,
        module: &str,
        method: &str,
        param: Value,
    ) -> Result<Value> {
        let req0 = self.musicu_unchecked(comm, module, method, param).await?;
        Self::check_musicu_code(req0, module, method)
    }

    /// Call `musicu.fcg` with session credentials, automatically refreshing
    /// `musickey` (and retrying once with rebuilt `comm` + `Cookie`) if the
    /// key is past due or the server rejects it with `1000` / `104401`.
    async fn musicu_authed(
        &self,
        build_comm: impl Fn() -> Value,
        module: &str,
        method: &str,
        param: Value,
    ) -> Result<Value> {
        let past_due_refreshable = {
            let s = self.session.lock();
            let now = chrono::Utc::now().timestamp();
            s.is_valid() && s.is_past_due(now) && s.can_refresh()
        };
        if past_due_refreshable && let Err(e) = self.refresh_if_needed().await {
            if mono_core::is_session_expired(&e) {
                return Err(e);
            }
            log::warn!("qqmusic: pre-call refresh failed before {module}.{method}: {e}");
        }

        let used_musickey = self.session.lock().musickey.clone();
        let req0 = self
            .musicu_unchecked(build_comm(), module, method, param.clone())
            .await?;
        let code = req0["code"].as_i64().unwrap_or(0);
        // 1000 / 104401: the musickey was rejected (expired or revoked).
        if matches!(code, 1000 | 104401) && !used_musickey.is_empty() {
            log::info!(
                "qqmusic: {module}.{method} returned code {code}; attempting musickey refresh"
            );
            if self.force_refresh_session(&used_musickey).await? {
                let retry = self
                    .musicu_unchecked(build_comm(), module, method, param)
                    .await?;
                let retry_code = retry["code"].as_i64().unwrap_or(0);
                if matches!(retry_code, 1000 | 104401) && self.is_logged_in() {
                    return Err(self.health.expired(format!("{module}.{method}")));
                }
                return Self::check_musicu_code(retry, module, method);
            }
        }
        Self::check_musicu_code(req0, module, method)
    }

    /// `req_0` of a `musics.fcg` call, whatever its `code`.
    pub(crate) async fn musicu_unchecked(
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
        let v: Value = serde_json::from_str(&text).with_context(|| {
            t!("error.non_json", status = status, body = truncate(&text)).into_owned()
        })?;
        let req0 = &v["req_0"];
        if req0.is_null() {
            bail!(t!("error.no_req0", body = truncate(&text)).into_owned());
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
        self.musicu_authed(|| self.comm_block(), module, method, param)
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
            bail!(t!("error.song_id", mid = song_mid).into_owned());
        }
        Ok(id)
    }

    /// Loudness gain for [`StreamSource::gain_mb`], from the track cache or
    /// the song detail.
    async fn song_gain_mb(&self, song_mid: &str) -> Option<i32> {
        let cached = self.track_cache.lock().get(song_mid).and_then(|e| e.gain);
        let (gain, peak) = match cached {
            Some(g) => g,
            None => {
                let info = self.resolve_song_detail(song_mid).await.ok()?;
                let g = parse::volume_gain(&info)?;
                self.track_cache
                    .lock()
                    .entry(song_mid.to_string())
                    .or_default()
                    .gain = Some(g);
                g
            }
        };
        mono_core::replay_gain_mb(gain, peak)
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
            "ctx": 1,
        });
        if let Some(fname) = filename
            && let Value::Object(map) = &mut param
        {
            map.insert("filename".into(), json!([fname]));
        }
        let v = self
            .musicu_authed(
                || self.vkey_comm_block(),
                "music.vkey.GetVkey",
                "UrlGetVkey",
                param,
            )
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
            bail!(t!("error.login_required").into_owned());
        }
        Ok(s)
    }

    fn remember_dir_id(&self, tid: &str, item: &Value) {
        let dir_id = parse::num_u64(&item["dirId"]).max(parse::num_u64(&item["dirid"]));
        if dir_id > 0 {
            self.playlist_dir_ids.lock().insert(tid.to_string(), dir_id);
        }
    }

    async fn resolve_playlist_dir_id(&self, playlist_id: &str) -> Result<u64> {
        if let Some(&dir_id) = self.playlist_dir_ids.lock().get(playlist_id) {
            return Ok(dir_id);
        }
        let s = self.require_login()?;
        // Try listing user's own playlists first.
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
                if let Some(pl) = parse::playlist_summary(item) {
                    self.remember_dir_id(&pl.id, item);
                }
            }
        }
        if let Some(&dir_id) = self.playlist_dir_ids.lock().get(playlist_id) {
            return Ok(dir_id);
        }
        // Fallback: fetch playlist detail (`uniform_get_Dissinfo`) which includes `dirinfo.dirid`.
        if let Ok(disstid) = playlist_id.parse::<u64>()
            && let Ok(v) = self
                .musicu_raw(
                    "music.srfDissInfo.aiDissInfo",
                    "uniform_get_Dissinfo",
                    json!({
                        "disstid": disstid,
                        "userinfo": 0,
                        "tag": 0,
                        "orderlist": 0,
                        "song_begin": 0,
                        "song_num": 1,
                        "onlysonglist": 0,
                        "enc_host_uin": "",
                    }),
                )
                .await
        {
            self.remember_dir_id(playlist_id, &v["data"]["dirinfo"]);
            if let Some(&dir_id) = self.playlist_dir_ids.lock().get(playlist_id) {
                return Ok(dir_id);
            }
        }
        bail!(t!("error.playlist_dir", id = playlist_id).into_owned())
    }
}

fn truncate(s: &str) -> String {
    s.chars().take(200).collect()
}

fn unescape_html(s: &str) -> String {
    s.replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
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

impl QqMusicProvider {
    /// One page of the recommended playlists.
    async fn recommended_playlists(&self, page: u32) -> Result<Vec<PlaylistSummary>> {
        const SIZE: u32 = 30;
        let v = self
            .musicu_raw(
                "music.playlist.PlaylistSquare",
                "GetRecommendFeed",
                json!({ "From": page.saturating_mul(SIZE), "Size": SIZE }),
            )
            .await?;
        Ok(v["data"]["List"]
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
            .unwrap_or_default())
    }
}

#[async_trait]
impl MusicProvider for QqMusicProvider {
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

    fn session_health(&self) -> Option<&SessionHealth> {
        Some(&self.health)
    }

    async fn keep_alive(&self) -> Result<()> {
        self.refresh_if_needed().await
    }

    fn logout(&self) {
        *self.session.lock() = QqSession::default();
        self.pending_qr.lock().clear();
    }

    async fn login_start(&self, method: LoginMethod) -> Result<LoginChallenge> {
        match method {
            LoginMethod::Qr(QrVariant::WeChat) => self.create_wechat_qr().await,
            LoginMethod::Qr(QrVariant::Qq | QrVariant::App) => self.create_qq_qr().await,
            LoginMethod::Password
            | LoginMethod::SmsCode
            | LoginMethod::BrowserCookie
            | LoginMethod::OAuthPkce => unsupported("unsupported.login_method"),
        }
    }

    async fn login_send_code(&self, phone: &str, country_code: &str) -> Result<()> {
        self.send_sms_code(phone, country_code).await
    }

    async fn login_with(&self, credentials: &Credentials) -> Result<()> {
        match credentials {
            Credentials::SmsCode {
                phone,
                code,
                country_code,
            } => self.sms_login(phone, code, country_code).await,
            Credentials::Password { .. } => unsupported("unsupported.login_method"),
        }
    }

    async fn login_poll(&self, challenge: &LoginChallenge) -> Result<LoginStatus> {
        match challenge {
            LoginChallenge::Qr { key, .. } => self.check_qr(key).await,
            LoginChallenge::Cookie { .. } | LoginChallenge::OAuth { .. } => {
                unsupported("unsupported.login_method")
            }
        }
    }

    async fn current_user(&self) -> Result<Option<UserProfile>> {
        if !self.is_logged_in() {
            return Ok(None);
        }
        if let Err(e) = self.refresh_if_needed().await {
            if mono_core::is_session_expired(&e) {
                return Err(e);
            }
            log::warn!("qqmusic: startup refresh failed: {e}");
        }
        let s = self.session.lock().clone();
        // Verify & hydrate nickname/avatar via Homepage/UserInfo service.
        let mut nickname = s.nickname.clone();
        let mut avatar_url = s.avatar_url.clone();
        let mut uid = if !s.encrypt_uin.is_empty() {
            s.encrypt_uin.clone()
        } else {
            s.uin_str()
        };

        let info = self
            .musicu_raw(
                "music.UserInfo.userInfoServer",
                "GetLoginUserInfo",
                json!({}),
            )
            .await;
        if let Err(e) = &info
            && mono_core::is_session_expired(e)
        {
            return Err(info.unwrap_err());
        }
        if let Ok(v) = info {
            let d = &v["data"];
            let info = if d["info"].is_object() { &d["info"] } else { d };
            if let Some(n) = info["nick"]
                .as_str()
                .or_else(|| d["nick"].as_str())
                .filter(|x| !x.is_empty())
            {
                nickname = n.to_string();
            }
            if let Some(a) = parse::https_url(&info["logo"])
                .or_else(|| parse::https_url(&d["headurl"]))
                .or_else(|| parse::https_url(&d["headimgurl"]))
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
            nickname = t!("fallback.qq_user", uin = s.uin_str()).into_owned();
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
                title: t!("home.daily_title").into_owned(),
                subtitle: t!("home.daily_subtitle").into_owned(),
            });
        }
        let mut items = self.recommended_playlists(0).await.unwrap_or_default();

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
            title: t!("home.recommended_playlists").into_owned(),
            items,
        });
        Ok(sections)
    }

    async fn home_more(&self, page: u32) -> Result<Vec<HomeSection>> {
        // The first page is the one `home` shows.
        let items = self.recommended_playlists(page.saturating_add(1)).await?;
        Ok(vec![HomeSection::PlaylistGrid {
            title: t!("home.recommended_playlists").into_owned(),
            items,
        }])
    }

    async fn charts(&self) -> Result<Vec<ChartSummary>> {
        /// Official flagship song charts in display order (热歌榜 first).
        const PREFERRED: &[&str] = &[
            "26",  // 热歌榜
            "62",  // 飙升榜
            "427", // 新歌榜
            "4",   // 流行指数榜
            "60",  // 抖音热歌榜
            "28",  // 网络歌曲榜
            "3",   // 欧美榜
            "16",  // 韩国榜
            "17",  // 日本榜
        ];
        /// Non-song charts (albums, MVs) excluded from song rankings.
        const EXCLUDED: &[i64] = &[23, 201];
        const MAX_CHARTS: usize = 8;

        let v = self
            .musicu_raw("musicToplist.ToplistInfoServer", "GetAll", json!({}))
            .await?;
        let mut all = Vec::new();
        if let Some(groups) = v["data"]["group"].as_array() {
            for g in groups {
                if let Some(list) = g["toplist"].as_array() {
                    for item in list {
                        let top_id = item["topId"].as_i64().unwrap_or(0);
                        let total = parse::num_u64(&item["totalNum"]);
                        if EXCLUDED.contains(&top_id) || total < 10 {
                            continue;
                        }
                        if let Some(summary) = parse::chart_summary(item)
                            && !all.iter().any(|c: &ChartSummary| c.id == summary.id)
                        {
                            all.push(summary);
                        }
                    }
                }
            }
        }

        let mut out = Vec::with_capacity(MAX_CHARTS);
        for pref in PREFERRED {
            if let Some(c) = all.iter().find(|c| c.id == *pref) {
                out.push(c.clone());
                if out.len() >= MAX_CHARTS {
                    return Ok(out);
                }
            }
        }
        let mut rest: Vec<ChartSummary> = all
            .into_iter()
            .filter(|c| !out.iter().any(|x| x.id == c.id))
            .collect();
        rest.sort_by_key(|c| std::cmp::Reverse(c.play_count));
        for c in rest {
            if out.len() >= MAX_CHARTS {
                break;
            }
            out.push(c);
        }
        Ok(out)
    }

    async fn chart(&self, id: &str) -> Result<Chart> {
        let top_id: i64 = id
            .trim()
            .parse()
            .with_context(|| format!("invalid QQ Music chart id: {id}"))?;
        let v = self
            .musicu_raw(
                "musicToplist.ToplistInfoServer",
                "GetDetail",
                json!({
                    "topId": top_id,
                    "offset": 0,
                    "num": 100,
                    "period": "",
                }),
            )
            .await?;
        let meta = &v["data"]["data"];
        let summary = parse::chart_summary(meta).unwrap_or(ChartSummary {
            id: id.to_string(),
            name: id.to_string(),
            cover_url: None,
            update_hint: None,
            play_count: 0,
        });
        let description = meta["intro"]
            .as_str()
            .map(|s| s.replace("<br>", "\n").replace("<br/>", "\n"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let song_metas = meta["song"].as_array().cloned().unwrap_or_default();
        let tracks = self.cache_tracks(&v["data"]["songInfoList"]);
        let entries = tracks
            .into_iter()
            .enumerate()
            .map(|(i, track)| {
                let rank_meta = song_metas.get(i);
                let rank = rank_meta
                    .and_then(|m| m["rank"].as_u64())
                    .filter(|&r| r > 0)
                    .map(|r| r as u32)
                    .unwrap_or((i + 1) as u32);
                let trend = rank_meta.and_then(parse::chart_rank_trend);
                ChartEntry { rank, trend, track }
            })
            .collect();
        Ok(Chart {
            summary,
            description,
            entries,
        })
    }

    async fn radio(&self, seed: Option<&str>) -> Result<Vec<Track>> {
        match seed {
            // 猜你喜欢 (radio 99): personal, needs login.
            None => {
                self.require_login()?;
                let v = self
                    .musicu_raw(
                        "music.radioProxy.MbTrackRadioSvr",
                        "get_radio_track",
                        json!({ "id": 99, "num": 10, "from": 0, "scene": 0, "song_ids": [] }),
                    )
                    .await?;
                Ok(self.cache_tracks(&v["data"]["tracks"]))
            }
            Some(mid) => {
                let song_id = self.song_numeric_id(mid).await?;
                let v = self
                    .musicu_raw(
                        "music.recommend.TrackRelationServer",
                        "GetSimilarSongs",
                        json!({ "songid": song_id }),
                    )
                    .await?;
                let items: Vec<Value> = v["data"]["vecSong"]
                    .as_array()
                    .map(|a| a.iter().map(|x| x["track"].clone()).collect())
                    .unwrap_or_default();
                Ok(self.cache_tracks(&Value::Array(items)))
            }
        }
    }

    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        self.require_login()?;
        let v = self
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
            .await?;

        // Daily 30 lives inside `data.v_shelf[].v_niche[].v_card[]` with `subtype == 510`
        // (or title containing "每日"); its `id` is a dynamic playlist disstid.
        let mut candidate_tids: Vec<String> = Vec::new();
        if let Some(shelves) = v["data"]["v_shelf"].as_array() {
            for shelf in shelves {
                let Some(niches) = shelf["v_niche"].as_array() else {
                    continue;
                };
                for niche in niches {
                    let Some(cards) = niche["v_card"].as_array() else {
                        continue;
                    };
                    for card in cards {
                        let subtype = card["subtype"].as_i64().unwrap_or(0);
                        let title = card["title"].as_str().unwrap_or("");
                        if (subtype == 510
                            || title.contains("每日30")
                            || title.contains("每日推荐"))
                            && let Some(tid) = parse::id_str(&card["id"])
                        {
                            if subtype == 510 {
                                candidate_tids.insert(0, tid);
                            } else {
                                candidate_tids.push(tid);
                            }
                        }
                    }
                }
            }
        }

        for tid in candidate_tids {
            if let Ok(pl) = self.playlist(&tid).await
                && !pl.tracks.is_empty()
            {
                return Ok(pl.tracks);
            }
        }

        bail!(t!("error.daily_missing").into_owned())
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

        // 1. Created playlists (includes dirId 201 = 我喜欢).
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
                    self.remember_dir_id(&pl.id, item);
                    // Always tag created playlists with `owner` so `split_playlists()` classifies them as created.
                    pl.creator = Some(owner.clone());
                    out.push(pl);
                }
            }
        }

        // Legacy fallback for created playlists if GetPlaylistByUin returned empty.
        if out.is_empty() {
            let cookie = self.session.lock().cookie_header();
            let url = format!(
                "https://c6.y.qq.com/rsc/fcgi-bin/fcg_user_created_diss?hostuin={}&sin=0&size=200&format=json&inCharset=utf8&outCharset=utf-8",
                s.uin_str()
            );
            if let Ok(resp) = self
                .http
                .get(&url)
                .header(header::USER_AGENT, WEB_UA)
                .header(header::REFERER, "https://y.qq.com/")
                .header(header::COOKIE, cookie)
                .send()
                .await
                && let Ok(v) = resp.json::<Value>().await
                && let Some(arr) = v["data"]["disslist"].as_array()
            {
                for item in arr {
                    if let Some(mut pl) = parse::playlist_summary(item) {
                        self.remember_dir_id(&pl.id, item);
                        pl.creator = Some(owner.clone());
                        out.push(pl);
                    }
                }
            }
        }

        // 2. Subscribed / collected playlists via `fcg_get_profile_order_asset.fcg`.
        let fav_cookie = self.session.lock().cookie_header();
        let fav_url = format!(
            "https://c.y.qq.com/fav/fcgi-bin/fcg_get_profile_order_asset.fcg?ct=20&cid=205360956&userid={}&reqtype=3&sin=0&ein=200&format=json",
            s.uin_str()
        );
        if let Ok(resp) = self
            .http
            .get(&fav_url)
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://y.qq.com/")
            .header(header::COOKIE, fav_cookie)
            .send()
            .await
            && let Ok(v) = resp.json::<Value>().await
            && let Some(arr) = v["data"]["cdlist"].as_array()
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
        self.remember_dir_id(id, dir);
        let summary = PlaylistSummary {
            id: id.to_string(),
            name: dir["title"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| t!("fallback.playlist").into_owned()),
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

    async fn hot_searches(&self) -> Result<Vec<String>> {
        let v = self
            .musicu_raw(
                "music.musicsearch.HotkeyService",
                "GetHotkeyForQQMusicMobile",
                json!({ "searchid": "", "remoteplace": "txt.yqq.top", "from": "music_search" }),
            )
            .await?;
        let words = v["data"]["vec_hotkey"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["query"].as_str().or_else(|| d["title"].as_str()));
        Ok(mono_core::clean_keywords(words, 10))
    }

    async fn search_suggestions(&self, keyword: &str) -> Result<Vec<String>> {
        let v = self
            .musicu_raw(
                "music.smartboxCgi.SmartBoxCgi",
                "GetSmartBoxResult",
                json!({ "search_id": "", "query": keyword, "num_per_page": 10, "page_idx": 1 }),
            )
            .await?;
        let words = v["data"]["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["hint"].as_str());
        Ok(mono_core::clean_keywords(words, 10))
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
        let max_per_page = match kind {
            // QQ Music silently returns 0 artists when `num_per_page > 30`.
            SearchKind::Artists => 30,
            _ => 60,
        };
        let per_page = limit.clamp(1, max_per_page);
        let page_num = (offset / per_page) + 1;
        let v = self
            .musicu_raw(
                "music.search.SearchCgiService",
                "DoSearchForQQMusicLite",
                json!({
                    "query": keyword,
                    "page_num": page_num,
                    "num_per_page": per_page,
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
            .map(str::to_string)
            .unwrap_or_else(|| t!("fallback.album").into_owned())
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
            name = t!("fallback.artist").into_owned();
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
        let gain_mb = self.song_gain_mb(track_id).await;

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
                    duration_ms: None,
                    gain_mb,
                    ..Default::default()
                }));
            }
        }

        // Last-resort: let QQ Music pick default URL, or 30s trial preview (`RS02`) for VIP tracks.
        let fallbacks: [Option<String>; 2] = [None, Some(format!("RS02{media_mid}.mp3"))];
        for fname in fallbacks {
            if let Ok((url, returned, expires_at)) =
                self.request_vkey(track_id, fname.as_deref()).await
                && !url.is_empty()
            {
                let is_rs02 = fname.as_deref().is_some_and(|f| f.starts_with("RS02"));
                let ext = returned
                    .as_deref()
                    .and_then(|f| f.rsplit('.').next())
                    .unwrap_or(if is_rs02 { "mp3" } else { "m4a" })
                    .to_ascii_lowercase();
                let trial = is_rs02
                    || returned.as_deref().is_some_and(|f| f.starts_with("RS02"))
                    || url.contains("RS02");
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
                    duration_ms: None,
                    gain_mb,
                    ..Default::default()
                }));
            }
        }

        if !self.is_logged_in() {
            bail!(t!("error.login_to_play").into_owned());
        }
        bail!(t!("error.no_source").into_owned())
    }

    async fn track_qualities(&self, track_id: &str) -> Result<Vec<Quality>> {
        let info = self.resolve_song_detail(track_id).await?;
        Ok(parse::file_qualities(&info["file"]))
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let decode_field = |field: &Value| -> Option<String> {
            let s = field.as_str()?.trim();
            if s.is_empty() {
                return None;
            }
            if let Ok(decrypted) = qrc::decrypt_qrc_hex(s) {
                return Some(decrypted);
            }
            let decoded = if let Ok(bytes) = STANDARD.decode(s)
                && let Ok(text) = String::from_utf8(bytes)
            {
                text
            } else {
                s.to_string()
            };
            Some(unescape_html(&decoded))
        };

        // 1. Try word-by-word QRC first (`qrc: 1, crypt: 1`).
        match self
            .musicu_raw(
                "music.musichallSong.PlayLyricInfo",
                "GetPlayLyricInfo",
                json!({
                    "songMID": track_id,
                    "crypt": 1,
                    "qrc": 1,
                    "qrc_t": 0,
                    "lrc_t": 0,
                    "roma": 1,
                    "trans": 1,
                    "trans_t": 0,
                }),
            )
            .await
        {
            Ok(v) => {
                let d = &v["data"];
                if let Some(raw_qrc) = decode_field(&d["lyric"]) {
                    let tr = decode_field(&d["trans"]).filter(|s| !s.trim().is_empty());
                    let rm = decode_field(&d["roma"]).filter(|s| !s.trim().is_empty());
                    let parsed =
                        Lyrics::from_qrc(&raw_qrc, tr.as_deref()).with_romaji(rm.as_deref());
                    if !parsed.is_empty() {
                        return Ok(parsed);
                    }
                }
            }
            Err(e) if e.to_string().contains("24001") => {
                // Error 24001 means no lyrics exist for this track (e.g. instrumental).
                return Ok(Lyrics::default());
            }
            Err(_) => {}
        }

        // 2. Fallback to standard line-level LRC.
        let v = match self
            .musicu_raw(
                "music.musichallSong.PlayLyricInfo",
                "GetPlayLyricInfo",
                json!({
                    "songMID": track_id,
                    "crypt": 0,
                    "lrc_t": 0,
                    "roma": 1,
                    "trans": 1,
                    "trans_t": 0,
                }),
            )
            .await
        {
            Ok(v) => v,
            Err(e) if e.to_string().contains("24001") => return Ok(Lyrics::default()),
            Err(e) => return Err(e),
        };
        let d = &v["data"];
        let lrc = decode_field(&d["lyric"]).unwrap_or_default();
        let tr = decode_field(&d["trans"]).filter(|s| !s.trim().is_empty());
        let rm = decode_field(&d["roma"]).filter(|s| !s.trim().is_empty());
        Ok(Lyrics::from_lrc(&lrc, tr.as_deref()).with_romaji(rm.as_deref()))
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
                "bFmtUtf8": true,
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
            "FavPlaylist"
        } else {
            "CancelFavPlaylist"
        };
        self.musicu_raw(
            "music.musicasset.PlaylistFavWrite",
            method,
            json!({ "v_tid": [tid], "dissid": tid }),
        )
        .await?;
        Ok(())
    }

    async fn create_playlist(&self, name: &str) -> Result<PlaylistSummary> {
        let s = self.require_login()?;
        let name = name.trim();
        if name.is_empty() {
            bail!(t!("error.playlist_name_empty").into_owned());
        }
        let v = self
            .musicu_raw(
                "music.musicasset.PlaylistBaseWrite",
                "AddPlaylist",
                json!({
                    "bFmtUtf8": true,
                    "dirName": name,
                }),
            )
            .await?;
        let d = &v["data"];
        let ret = d["retCode"].as_i64().unwrap_or(0);
        if ret != 0 {
            let msg = d["errMsg"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| t!("error.create_failed").into_owned());
            bail!(t!("error.create_api", code = ret, msg = msg).into_owned());
        }
        let tid = parse::id_str(&d["tid"])
            .or_else(|| parse::id_str(&d["dissid"]))
            .or_else(|| parse::id_str(&d["result"]["tid"]))
            .unwrap_or_default();
        let dir_id = parse::num_u64(&d["dirId"])
            .max(parse::num_u64(&d["dirid"]))
            .max(parse::num_u64(&d["result"]["dirId"]));
        if !tid.is_empty() && dir_id > 0 {
            self.playlist_dir_ids.lock().insert(tid.clone(), dir_id);
        }
        let owner = UserProfile {
            id: if !s.encrypt_uin.is_empty() {
                s.encrypt_uin.clone()
            } else {
                s.uin_str()
            },
            nickname: s.nickname,
            avatar_url: s.avatar_url,
        };
        Ok(PlaylistSummary {
            id: tid,
            name: name.to_string(),
            cover_url: None,
            play_count: 0,
            track_count: 0,
            creator: Some(owner),
            is_liked: false,
        })
    }

    async fn add_to_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        self.require_login()?;
        let dir_id = self.resolve_playlist_dir_id(playlist_id).await?;
        let song_id = self.song_numeric_id(track_id).await?;
        let tid: u64 = playlist_id.parse().unwrap_or(0);
        let v = self
            .musicu_raw(
                "music.musicasset.PlaylistDetailWrite",
                "AddSonglist",
                json!({
                    "dirId": dir_id,
                    "tid": tid,
                    "bFmtUtf8": true,
                    "v_songInfo": [{
                        "songType": 0,
                        "songId": song_id,
                    }],
                }),
            )
            .await?;
        let ret = v["data"]["retCode"].as_i64().unwrap_or(0);
        if ret != 0 {
            let msg = v["data"]["errMsg"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| t!("error.add_failed").into_owned());
            bail!(t!("error.add_api", code = ret, msg = msg).into_owned());
        }
        Ok(())
    }

    async fn remove_from_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        self.require_login()?;
        let dir_id = self.resolve_playlist_dir_id(playlist_id).await?;
        let song_id = self.song_numeric_id(track_id).await?;
        let tid: u64 = playlist_id.parse().unwrap_or(0);
        let v = self
            .musicu_raw(
                "music.musicasset.PlaylistDetailWrite",
                "DelSonglist",
                json!({
                    "dirId": dir_id,
                    "tid": tid,
                    "bFmtUtf8": true,
                    "v_songInfo": [{
                        "songType": 0,
                        "songId": song_id,
                    }],
                }),
            )
            .await?;
        let ret = v["data"]["retCode"].as_i64().unwrap_or(0);
        if ret != 0 {
            let msg = v["data"]["errMsg"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| t!("error.remove_failed").into_owned());
            bail!(t!("error.remove_api", code = ret, msg = msg).into_owned());
        }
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
                "GetAlbumFavInfo_v2",
                json!({
                    "euin": euin,
                    "offset": 0,
                    "size": 200,
                }),
            )
            .await?;
        let list = v["data"]["v_list"]
            .as_array()
            .or_else(|| v["data"]["v_album"].as_array())
            .or_else(|| v["data"]["list"].as_array())
            .map(|a| a.iter().filter_map(parse::album_summary).collect())
            .unwrap_or_default();
        Ok(list)
    }

    async fn set_album_saved(&self, album_id: &str, saved: bool) -> Result<()> {
        self.require_login()?;
        let method = if saved { "FavAlbum" } else { "CancelFavAlbum" };
        self.musicu_raw(
            "music.musicasset.AlbumFavWrite",
            method,
            json!({ "albumMID": album_id, "v_albumMid": [album_id] }),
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

    async fn set_comment_liked(
        &self,
        _track_id: &str,
        comment_id: &str,
        liked: bool,
    ) -> Result<()> {
        if !self.is_logged_in() {
            bail!(t!("error.login_qqmusic").into_owned());
        }
        let v = self
            .musicu_raw(
                "music.globalComment.CommentWrite",
                "PraiseComment",
                json!({
                    "new_": i32::from(liked),
                    "CmId": comment_id,
                    "Type": 1,
                    "IMEI": "",
                    "Ext": "",
                }),
            )
            .await?;
        match comment_write_code(&v) {
            0 => Ok(()),
            code => bail!(t!("error.like_failed", code = code).into_owned()),
        }
    }

    async fn post_comment(&self, track_id: &str, content: &str) -> Result<Comment> {
        if !self.is_logged_in() {
            bail!(t!("error.login_qqmusic").into_owned());
        }
        let song_id = self.song_numeric_id(track_id).await?;
        let v = self
            .musicu_raw(
                "music.globalComment.CommentWriteServer",
                "AddComment",
                json!({
                    "Content": content,
                    "BizType": 1,
                    "BizId": song_id.to_string(),
                    "BizSubType": 2,
                }),
            )
            .await?;
        match comment_write_code(&v) {
            0 => {}
            10009 => bail!(t!("error.comment_verify").into_owned()),
            code => bail!(t!("error.comment_post_failed", code = code).into_owned()),
        }
        let data = &v["data"];
        if let Some(c) = parse::comment(&data["Comment"]).or_else(|| parse::comment(data)) {
            return Ok(c);
        }
        // The response may only carry the new id: show it with our profile.
        let s = self.session.lock().clone();
        let id = data["CmId"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| format!("local-{}", mono_core::now_ms()));
        Ok(Comment {
            id,
            user: UserProfile {
                id: s.uin_str(),
                nickname: if s.nickname.is_empty() {
                    t!("fallback.me").into_owned()
                } else {
                    s.nickname.clone()
                },
                avatar_url: s.avatar_url.clone(),
            },
            content: content.to_string(),
            time_ms: mono_core::now_ms(),
            liked_count: 0,
            liked: false,
            location: None,
            reply_to: None,
        })
    }

    async fn comments(&self, track_id: &str, offset: u32, limit: u32) -> Result<CommentPage> {
        let song_id = self.song_numeric_id(track_id).await?;
        // QQ Music's `GetNewCommentList` rejects `PageSize > 25` with error 10000.
        let page_size = limit.clamp(1, 25);
        let page_num = offset / page_size;
        let last_seq = if offset == 0 {
            self.comment_cursors.lock().remove(track_id);
            String::new()
        } else {
            self.comment_cursors
                .lock()
                .get(track_id)
                .cloned()
                .unwrap_or_default()
        };
        let latest = self
            .musicu_raw(
                "music.globalComment.CommentRead",
                "GetNewCommentList",
                json!({
                    "BizType": 1,
                    "BizId": song_id.to_string(),
                    "LastCommentSeqNo": last_seq,
                    "PageSize": page_size,
                    "PageNum": page_num,
                    "FromCommentId": "",
                    "WithHot": i32::from(offset == 0),
                    "PicEnable": 1,
                    "LastTotal": 0,
                    "LastTotalVer": "0",
                }),
            )
            .await?;
        let latest_list = &latest["data"]["CommentList"];
        let total = parse::num_u64(&latest["data"]["TotalCmNum"])
            .max(parse::num_u64(&latest_list["Total"]));
        let raw_comments = &latest_list["Comments"];
        if let Some(seq) = raw_comments
            .as_array()
            .and_then(|arr| arr.last())
            .and_then(|c| c["SeqNo"].as_str())
            .filter(|s| !s.is_empty())
        {
            self.comment_cursors
                .lock()
                .insert(track_id.to_string(), seq.to_string());
        }
        let comments = parse::comments(raw_comments);
        let has_more = latest_list["HasMore"].as_i64().unwrap_or(0) == 1
            || ((offset as u64 + comments.len() as u64) < total && !comments.is_empty());

        let hot = if offset == 0 {
            let embedded_hot = parse::comments(&latest["data"]["CommentList2"]["Comments"]);
            if !embedded_hot.is_empty() {
                embedded_hot
            } else if let Ok(hot_resp) = self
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
