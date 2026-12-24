//! NetEase Cloud Music provider.
//!
//! All requests go straight from the user's device to NetEase (no proxy),
//! using the same `weapi` / `eapi` encryption the official clients use.

pub mod crypto;
mod parse;
rust_i18n::i18n!("locales", fallback = "en");

use rust_i18n::t;

use std::collections::BTreeMap;

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use mono_core::{
    AlbumSummary, ArtistSummary, Capabilities, Capability, Chart, ChartEntry, ChartSummary,
    Comment, CommentPage, Credentials, HomeSection, LoginChallenge, LoginMethod, LoginStatus,
    Lyrics, MusicProvider, PlaybackRoute, Playlist, PlaylistSummary, ProviderCapabilities,
    ProviderId, QrImage, QrVariant, Quality, SearchKind, SearchPage, SearchResults, SessionExpired,
    SessionHealth, StreamSource, Track, UserProfile, now_ms, unsupported,
};
use parking_lot::Mutex;
use reqwest::header::{self, HeaderMap, HeaderValue};
use serde_json::{Value, json};

const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36 Edg/124.0.0.0";
const PC_UA: &str = "Mozilla/5.0 (Windows NT 10.0; WOW64) AppleWebKit/537.36 (KHTML, like Gecko) Safari/537.36 Chrome/91.0.4472.164 NeteaseMusicDesktop/3.0.18.203152";
const PC_APPVER: &str = "3.0.18.203152";

/// Synthetic playlist ID representing the signed-in user's NetEase Cloud Disk.
pub const CLOUD_PLAYLIST_ID: &str = "netease-cloud-disk";

const LOGIN_METHODS: &[LoginMethod] = &[
    LoginMethod::Password,
    LoginMethod::SmsCode,
    LoginMethod::Qr(QrVariant::App),
];
/// Cookies that make up a signed-in session.
const SESSION_COOKIES: [&str; 4] = ["MUSIC_U", "__csrf", "MUSIC_R_T", "MUSIC_A_T"];
/// Cookies accepted from server responses and persisted sessions.
const ALLOWED_COOKIES: [&str; 6] = [
    "MUSIC_U",
    "__csrf",
    "NMTID",
    "MUSIC_R_T",
    "MUSIC_A_T",
    "_ntes_nuid",
];
/// Maximum size of a JSON API response body we will buffer into memory.
const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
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
    Capability::LikeCount,
    Capability::Radio,
    Capability::Charts,
    Capability::PlaylistWrite,
]);

pub struct NetEaseProvider {
    http: reqwest::Client,
    cookies: Mutex<BTreeMap<String, String>>,
    /// Logged-in user id, cached by `current_user` (needed by some endpoints).
    user_id: Mutex<Option<String>>,
    health: SessionHealth,
    /// Set by a `-462` answer, see [`MusicProvider::take_verification_url`].
    verification_url: Mutex<Option<String>>,
}

impl Default for NetEaseProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl NetEaseProvider {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .gzip(true)
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(std::time::Duration::from_secs(20))
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("http client");
        let mut cookies = BTreeMap::new();
        cookies.insert("_ntes_nuid".into(), crypto::random_hex(32));
        cookies.insert("NMTID".into(), crypto::random_hex(16));
        Self {
            http,
            cookies: Mutex::new(cookies),
            user_id: Mutex::new(None),
            health: SessionHealth::default(),
            verification_url: Mutex::new(None),
        }
    }

    fn cookie(&self, name: &str) -> Option<String> {
        self.cookies.lock().get(name).cloned()
    }

    fn csrf(&self) -> String {
        self.cookie("__csrf").unwrap_or_default()
    }

    fn cookie_header(&self, extra: &[(&str, &str)]) -> String {
        let cookies = self.cookies.lock();
        let mut parts: Vec<String> = cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
        parts.push("__remember_me=true".into());
        for (k, v) in extra {
            parts.push(format!("{k}={v}"));
        }
        parts.join("; ")
    }

    fn absorb_cookies(&self, headers: &HeaderMap) {
        for value in headers.get_all(header::SET_COOKIE) {
            if let Ok(s) = value.to_str() {
                self.absorb_cookie_str(s);
            }
        }
    }

    /// Accepts both a single `Set-Cookie` value and the `cookie` string that
    /// the QR login response carries in its body (`a=1; Path=/; b=2; ...`).
    fn absorb_cookie_str(&self, s: &str) {
        let mut cookies = self.cookies.lock();
        for pair in s.split(';') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            if !matches!(
                k,
                "MUSIC_U" | "__csrf" | "NMTID" | "MUSIC_R_T" | "MUSIC_A_T"
            ) {
                continue;
            }
            if v.is_empty() || v == "deleted" {
                log::debug!("cookie cleared: {k}");
                cookies.remove(k);
                continue;
            }
            if !is_valid_cookie_value(v) {
                log::warn!("ignoring invalid cookie value for {k}");
                continue;
            }
            log::debug!("cookie received: {k}");
            cookies.insert(k.to_string(), v.to_string());
        }
    }

    async fn read_json(&self, resp: reqwest::Response) -> Result<Value> {
        self.absorb_cookies(resp.headers());
        let status = resp.status();
        let retry_after = resp
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = read_body_limited(resp, MAX_JSON_BYTES).await?;
        let text = String::from_utf8_lossy(&bytes);
        if !status.is_success() {
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && let Some(ra) = retry_after
            {
                bail!(
                    "NetEase HTTP error ({status}, retry-after: {ra}): {}",
                    truncate(&text)
                );
            }
            bail!("NetEase HTTP error ({status}): {}", truncate(&text));
        }
        let v: Value = serde_json::from_str(&text).with_context(|| {
            format!("NetEase returned non-JSON ({status}): {}", truncate(&text))
        })?;
        if let Some(url) = verification_url(&v) {
            *self.verification_url.lock() = Some(url);
        }
        Ok(v)
    }

    /// [`check_code`], raising the session flag when a signed-in request is
    /// answered with 301 (needs login).
    fn checked(&self, v: &Value, path: &str) -> Result<()> {
        let res = check_code(v, path);
        if let Err(e) = &res
            && mono_core::is_session_expired(e)
            && self.is_logged_in()
        {
            return Err(self.health.expired(path.to_string()));
        }
        res
    }

    /// POST a weapi request. `path` is the part after `/weapi`, e.g. `/user/playlist`.
    async fn weapi(&self, path: &str, data: Value) -> Result<Value> {
        let v = self.weapi_unchecked(path, data).await?;
        self.checked(&v, path)?;
        Ok(v)
    }

    async fn weapi_unchecked(&self, path: &str, mut data: Value) -> Result<Value> {
        let csrf = self.csrf();
        if let Value::Object(map) = &mut data {
            map.insert("csrf_token".into(), Value::String(csrf.clone()));
        }
        let (params, enc_sec_key) = crypto::weapi(&data.to_string());
        let url = format!("https://music.163.com/weapi{path}");
        let resp = self
            .http
            .post(url)
            .query(&[("csrf_token", csrf.as_str())])
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://music.163.com")
            .header(header::COOKIE, self.cookie_header(&[("os", "pc")]))
            .form(&[("params", params), ("encSecKey", enc_sec_key)])
            .send()
            .await?;
        self.read_json(resp).await
    }

    /// POST an eapi request. `path` is the API path without prefix, e.g.
    /// `/song/enhance/player/url/v1`.
    async fn eapi(&self, path: &str, data: Value) -> Result<Value> {
        let v = self.eapi_unchecked(path, data).await?;
        self.checked(&v, path)?;
        Ok(v)
    }

    async fn eapi_unchecked(&self, path: &str, mut data: Value) -> Result<Value> {
        let csrf = self.csrf();
        let device_id = self.cookie("_ntes_nuid").unwrap_or_default();
        let request_id = format!(
            "{}_{:04}",
            chrono::Utc::now().timestamp_millis(),
            rand::random::<u16>() % 1000
        );
        let mut head: Vec<(&str, String)> = vec![
            (
                "osver",
                "Microsoft-Windows-10-Professional-build-19045-64bit".into(),
            ),
            ("deviceId", device_id),
            ("os", "pc".into()),
            ("appver", PC_APPVER.into()),
            ("versioncode", "140".into()),
            ("buildver", chrono::Utc::now().timestamp().to_string()),
            ("resolution", "1920x1080".into()),
            ("__csrf", csrf),
            ("channel", "netease".into()),
            ("requestId", request_id),
        ];
        if let Some(u) = self.cookie("MUSIC_U") {
            head.push(("MUSIC_U", u));
        }
        let header_obj: serde_json::Map<String, Value> = head
            .iter()
            .map(|(k, v)| (k.to_string(), Value::String(v.clone())))
            .collect();
        if let Value::Object(map) = &mut data {
            map.insert("header".into(), Value::Object(header_obj));
            map.insert("e_r".into(), Value::Bool(false));
        }
        let api_path = format!("/api{path}");
        let params = crypto::eapi(&api_path, &data.to_string());
        let cookie = head
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        let resp = self
            .http
            .post(format!("https://interface.music.163.com/eapi{path}"))
            .header(header::USER_AGENT, PC_UA)
            .header(header::REFERER, "https://music.163.com")
            .header(header::COOKIE, HeaderValue::from_str(&cookie)?)
            .form(&[("params", params)])
            .send()
            .await?;
        self.read_json(resp).await
    }

    /// Raw weapi call, for probing endpoints in examples/tests.
    #[doc(hidden)]
    pub async fn raw_weapi(&self, path: &str, data: Value) -> Result<Value> {
        self.weapi(path, data).await
    }

    /// Raw eapi call, for probing endpoints in examples/tests.
    #[doc(hidden)]
    pub async fn raw_eapi(&self, path: &str, data: Value) -> Result<Value> {
        self.eapi(path, data).await
    }

    /// Account-changing call: weapi first, falling back to the desktop eapi
    /// only when weapi is explicitly rejected by risk control (-460 / -462).
    async fn write(&self, path: &str, data: Value) -> Result<Value> {
        match self.weapi(path, data.clone()).await {
            Err(e) if is_api_code(&e, &[-460, -462]) => {
                log::info!("{path}: weapi blocked by risk control, retrying via eapi");
                self.eapi(path, data).await
            }
            other => other,
        }
    }

    /// Sign-in calls report their own codes (502 wrong password, 8821 needs
    /// a captcha, ...), so they skip `check_code`. The desktop client's eapi
    /// goes first since it sees less risk control; weapi is the fallback.
    async fn login_call(&self, path: &str, data: Value) -> Result<Value> {
        let v = self.eapi_unchecked(path, data.clone()).await?;
        if matches!(v["code"].as_i64(), Some(-460 | -462)) {
            log::info!("{path}: eapi blocked, retrying via weapi");
            return self.weapi_unchecked(path, data).await;
        }
        Ok(v)
    }

    async fn song_details(&self, ids: &[String]) -> Result<Vec<Track>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(500) {
            let c: Vec<Value> = chunk.iter().map(|id| json!({ "id": id })).collect();
            let v = self
                .weapi(
                    "/v3/song/detail",
                    json!({ "c": serde_json::to_string(&c)? }),
                )
                .await?;
            out.extend(parse::tracks(&v["songs"]));
        }
        Ok(out)
    }
}

#[derive(Debug)]
struct NetEaseApiError {
    code: i64,
    message: String,
}

impl std::fmt::Display for NetEaseApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NetEaseApiError {}

fn is_api_code(err: &anyhow::Error, codes: &[i64]) -> bool {
    err.downcast_ref::<NetEaseApiError>()
        .is_some_and(|e| codes.contains(&e.code))
}

fn is_valid_cookie_value(v: &str) -> bool {
    !v.is_empty() && v != "deleted" && v.bytes().all(|b| (0x21..=0x7E).contains(&b) && b != b';')
}

fn require_numeric_id<'a>(id: &'a str, label: &str) -> Result<&'a str> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        bail!("invalid NetEase {label} id");
    }
    Ok(id)
}

fn json_id_list(id: &str, label: &str) -> Result<String> {
    let id = require_numeric_id(id, label)?;
    Ok(serde_json::to_string(&[id])?)
}

async fn read_body_limited(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        bail!("NetEase response too large ({len} bytes, limit {max_bytes})");
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            bail!("NetEase response exceeded {max_bytes} bytes limit");
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn truncate(s: &str) -> String {
    s.chars().take(200).collect()
}

/// The verification page of a `-462` answer; only NetEase's own HTTPS pages.
fn verification_url(v: &Value) -> Option<String> {
    if v["code"].as_i64() != Some(-462) {
        return None;
    }
    let url = v["data"]["url"].as_str()?;
    let host = url
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?;
    (host == "music.163.com" || host.ends_with(".music.163.com")).then(|| url.to_string())
}

/// Maps a sign-in / SMS response code to a user-facing error.
fn login_result(v: &Value) -> Result<()> {
    let Some(code) = v["code"].as_i64() else {
        log::warn!("netease login: missing integer code in response");
        bail!("NetEase login response missing integer code");
    };
    if code == 200 {
        return Ok(());
    }
    let server = v["message"]
        .as_str()
        .or_else(|| v["msg"].as_str())
        .filter(|m| !m.is_empty());
    match server {
        Some(m) => log::warn!("netease login: code {code}: {}", truncate(m)),
        None => log::warn!("netease login: code {code}"),
    }
    let msg = match (code, server) {
        (8821 | 8810 | 10004 | -460 | -462, _) => t!("login.needs_verification").into_owned(),
        (_, Some(m)) => m.to_string(),
        (400, None) => t!("login.bad_phone").into_owned(),
        (501, None) => t!("login.no_account").into_owned(),
        (502, None) => t!("login.wrong_password").into_owned(),
        (503, None) => t!("login.wrong_code").into_owned(),
        (405 | 509, None) => t!("login.too_frequent").into_owned(),
        (_, None) => t!("error.unknown").into_owned(),
    };
    bail!(t!("login.failed_code", code = code, msg = msg).into_owned())
}

fn check_code(v: &Value, path: &str) -> Result<()> {
    let Some(code) = v["code"].as_i64() else {
        bail!("NetEase API response missing integer code ({path})");
    };
    // QR login uses 800..=803 as status codes.
    if code == 200 || (800..=803).contains(&code) {
        return Ok(());
    }
    let msg = v["message"]
        .as_str()
        .or_else(|| v["msg"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| t!("error.unknown").into_owned());
    if code == 301 {
        return Err(SessionExpired(t!("error.login_required", path = path).into_owned()).into());
    }
    Err(NetEaseApiError {
        code,
        message: t!("error.api", code = code, msg = msg, path = path).into_owned(),
    }
    .into())
}

#[async_trait]
impl MusicProvider for NetEaseProvider {
    fn id(&self) -> ProviderId {
        ProviderId::NetEase
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            requires_login: true,
            login_methods: LOGIN_METHODS,
            features: FEATURES,
        }
    }

    fn export_session(&self) -> Option<String> {
        serde_json::to_string(&*self.cookies.lock()).ok()
    }

    fn import_session(&self, session: &str) {
        if let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(session) {
            let mut cookies = self.cookies.lock();
            for (k, v) in map {
                if ALLOWED_COOKIES.contains(&k.as_str()) && is_valid_cookie_value(&v) {
                    cookies.insert(k, v);
                }
            }
        }
    }

    fn is_logged_in(&self) -> bool {
        self.cookies.lock().contains_key("MUSIC_U")
    }

    fn session_health(&self) -> Option<&SessionHealth> {
        Some(&self.health)
    }

    fn take_verification_url(&self) -> Option<String> {
        self.verification_url.lock().take()
    }

    /// Renew the login cookie (`MUSIC_U` comes back via `Set-Cookie`).
    async fn keep_alive(&self) -> Result<()> {
        if !self.is_logged_in() {
            return Ok(());
        }
        self.weapi("/login/token/refresh", json!({}))
            .await
            .map(|_| ())
    }

    fn logout(&self) {
        let mut c = self.cookies.lock();
        for k in SESSION_COOKIES {
            c.remove(k);
        }
        *self.user_id.lock() = None;
    }

    async fn login_start(&self, method: LoginMethod) -> Result<LoginChallenge> {
        if method != LoginMethod::Qr(QrVariant::App) {
            return unsupported("unsupported.login_method");
        }
        let v = self
            .eapi("/login/qrcode/unikey", json!({ "type": 3 }))
            .await?;
        let key = v["unikey"]
            .as_str()
            .ok_or_else(|| anyhow!("missing unikey"))?
            .to_string();
        Ok(LoginChallenge::Qr {
            image: QrImage::Text(format!("https://music.163.com/login?codekey={key}")),
            key,
        })
    }

    async fn login_poll(&self, challenge: &LoginChallenge) -> Result<LoginStatus> {
        let LoginChallenge::Qr { key, .. } = challenge else {
            return unsupported("unsupported.login_method");
        };
        let v = self
            .eapi(
                "/login/qrcode/client/login",
                json!({ "key": key, "type": 3 }),
            )
            .await;
        let v = match v {
            Ok(v) => v,
            Err(e) if e.downcast_ref::<NetEaseApiError>().is_some() => {
                log::warn!("qr login rejected: {e}");
                return Ok(LoginStatus::Failed(e.to_string()));
            }
            Err(e) => {
                log::warn!("qr login check failed: {e}");
                return Err(e);
            }
        };
        let Some(code) = v["code"].as_i64() else {
            bail!("NetEase qr login response missing integer code");
        };
        log::info!("qr login status {code}");
        if code == 803 {
            if let Some(c) = v["cookie"].as_str() {
                self.absorb_cookie_str(c);
            }
            if !self.is_logged_in() {
                return Ok(LoginStatus::Failed(
                    t!("login.confirm_missing").into_owned(),
                ));
            }
        }
        Ok(match code {
            800 => LoginStatus::Expired,
            801 => LoginStatus::Waiting,
            802 => LoginStatus::Scanned {
                nickname: v["nickname"].as_str().map(str::to_string),
            },
            803 => LoginStatus::Confirmed,
            c => {
                let msg = v["message"]
                    .as_str()
                    .or_else(|| v["msg"].as_str())
                    .unwrap_or("");
                LoginStatus::Failed(format!("{c}: {msg}"))
            }
        })
    }

    async fn login_send_code(&self, phone: &str, country_code: &str) -> Result<()> {
        let v = self
            .login_call(
                "/sms/captcha/sent",
                json!({
                    "ctcode": country_code,
                    "secrete": "music_middleuser_pclogin",
                    "cellphone": phone,
                }),
            )
            .await?;
        login_result(&v)
    }

    async fn login_with(&self, credentials: &Credentials) -> Result<()> {
        let (path, data) = match credentials {
            Credentials::Password {
                account, password, ..
            } if account.contains('@') => (
                "/w/login",
                json!({
                    "type": "0",
                    "https": "true",
                    "username": account,
                    "password": crypto::md5_hex(password),
                    "rememberLogin": "true",
                }),
            ),
            Credentials::Password {
                account,
                password,
                country_code,
            } => (
                "/w/login/cellphone",
                json!({
                    "type": "1",
                    "https": "true",
                    "phone": account,
                    "countrycode": country_code,
                    "password": crypto::md5_hex(password),
                    "remember": "true",
                }),
            ),
            Credentials::SmsCode {
                phone,
                code,
                country_code,
            } => (
                "/w/login/cellphone",
                json!({
                    "type": "1",
                    "https": "true",
                    "phone": phone,
                    "countrycode": country_code,
                    "captcha": code,
                    "remember": "true",
                }),
            ),
        };
        let v = self.login_call(path, data).await?;
        login_result(&v)?;
        // The session arrives as `Set-Cookie`, absorbed by `read_json`.
        if !self.is_logged_in() {
            bail!(t!("login.confirm_missing").into_owned());
        }
        self.current_user().await?;
        Ok(())
    }

    async fn current_user(&self) -> Result<Option<UserProfile>> {
        if !self.is_logged_in() {
            return Ok(None);
        }
        let v = self.weapi("/w/nuser/account/get", json!({})).await?;
        let user = parse::user(&v["profile"]);
        if user.is_none() {
            // MUSIC_U is still there but no longer names an account.
            return Err(self.health.expired("/w/nuser/account/get"));
        }
        *self.user_id.lock() = user.as_ref().map(|u| u.id.clone());
        Ok(user)
    }

    async fn home(&self) -> Result<Vec<HomeSection>> {
        let mut sections = Vec::new();
        let items = if self.is_logged_in() {
            sections.push(HomeSection::DailyHero {
                title: t!("home.daily_title").into_owned(),
                subtitle: t!("home.daily_subtitle").into_owned(),
            });
            let v = self
                .weapi("/v1/discovery/recommend/resource", json!({}))
                .await?;
            parse::playlists(&v["recommend"])
        } else {
            let v = self
                .weapi(
                    "/personalized/playlist",
                    json!({ "limit": 30, "total": true, "n": 1000 }),
                )
                .await?;
            parse::playlists(&v["result"])
        };
        sections.push(HomeSection::PlaylistGrid {
            title: t!("home.recommended_playlists").into_owned(),
            items,
        });
        Ok(sections)
    }

    async fn charts(&self) -> Result<Vec<ChartSummary>> {
        /// Official flagship charts in display order (热歌榜 first).
        const PREFERRED: &[&str] = &[
            "3778678",    // 热歌榜
            "19723756",   // 飙升榜
            "3779629",    // 新歌榜
            "2884035",    // 原创榜
            "2809513713", // 欧美热歌榜
            "991319590",  // 网易云中文说唱榜
            "1978921795", // 网易云电音榜
            "5059644681", // 网易云日语榜
        ];
        const MAX_CHARTS: usize = 8;

        let v = self.weapi("/toplist/detail", json!({})).await?;
        let all: Vec<ChartSummary> = v["list"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(parse::chart_summary)
            .collect();

        let mut out = Vec::with_capacity(MAX_CHARTS);
        for pref in PREFERRED {
            if let Some(c) = all.iter().find(|c| c.id == *pref) {
                out.push(c.clone());
            }
        }
        // Fill remaining slots with the highest-play official charts.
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
        let id = require_numeric_id(id, "chart")?;
        let v = self
            .weapi(
                "/v6/playlist/detail",
                json!({ "id": id, "n": 100000, "s": 8 }),
            )
            .await?;
        let p = &v["playlist"];
        let summary = parse::chart_summary(p)
            .ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;
        let mut tracks = parse::tracks(&p["tracks"]);
        let raw_track_ids = p["trackIds"].as_array().cloned().unwrap_or_default();
        let ids: Vec<String> = raw_track_ids
            .iter()
            .take(200)
            .filter_map(|t| parse::id(&t["id"]))
            .collect();
        if ids.len() > tracks.len() {
            tracks = self.song_details(&ids).await?;
        }
        let trends = parse::chart_trend_map(&raw_track_ids);
        let entries = tracks
            .into_iter()
            .enumerate()
            .map(|(i, track)| ChartEntry {
                rank: (i + 1) as u32,
                trend: trends.get(track.id()).copied().flatten(),
                track,
            })
            .collect();
        Ok(Chart {
            summary,
            description: p["description"].as_str().map(str::to_string),
            entries,
        })
    }

    async fn radio(&self, seed: Option<&str>) -> Result<Vec<Track>> {
        match seed {
            // 私人 FM: a few tracks per call.
            None => {
                let v = self.weapi("/v1/radio/get", json!({})).await?;
                Ok(parse::tracks(&v["data"]))
            }
            Some(id) => {
                let id = require_numeric_id(id, "track")?;
                let v = self
                    .weapi(
                        "/v1/discovery/simiSong",
                        json!({ "songid": id, "limit": 20, "offset": 0 }),
                    )
                    .await?;
                Ok(parse::tracks(&v["songs"]))
            }
        }
    }

    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        let v = self
            .weapi("/v3/discovery/recommend/songs", json!({}))
            .await?;
        Ok(parse::tracks(&v["data"]["dailySongs"]))
    }

    async fn user_playlists(&self, user_id: &str) -> Result<Vec<PlaylistSummary>> {
        let user_id = require_numeric_id(user_id, "user")?;
        let v = self
            .weapi(
                "/user/playlist",
                json!({ "uid": user_id, "limit": 1000, "offset": 0, "includeVideo": true }),
            )
            .await?;
        let mut list = parse::playlists(&v["playlist"]);

        // Include the signed-in user's Cloud Disk as a virtual playlist when non-empty.
        if self.user_id.lock().as_deref() == Some(user_id)
            && let Ok(cv) = self
                .weapi("/v1/cloud/get", json!({ "limit": 1, "offset": 0 }))
                .await
        {
            let count = cv["count"].as_u64().unwrap_or(0);
            if count > 0 {
                let cover = cv["data"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(parse::cloud_track)
                    .and_then(|t| t.album.cover_url);
                let cloud = PlaylistSummary {
                    id: CLOUD_PLAYLIST_ID.to_string(),
                    name: t!("home.cloud_disk").into_owned(),
                    cover_url: cover,
                    play_count: 0,
                    track_count: count,
                    creator: Some(UserProfile {
                        id: user_id.to_string(),
                        nickname: t!("fallback.netease_user").into_owned(),
                        avatar_url: None,
                    }),
                    is_liked: false,
                };
                let insert_at = usize::from(list.first().is_some_and(|p| p.is_liked));
                list.insert(insert_at, cloud);
            }
        }
        Ok(list)
    }

    async fn playlist(&self, id: &str) -> Result<Playlist> {
        if id == CLOUD_PLAYLIST_ID {
            let mut tracks = Vec::new();
            let mut offset = 0u64;
            let limit = 200u64;
            let mut total = 0u64;
            for _ in 0..25 {
                let v = self
                    .weapi("/v1/cloud/get", json!({ "limit": limit, "offset": offset }))
                    .await?;
                total = v["count"].as_u64().unwrap_or(total);
                let raw_arr = v["data"].as_array();
                let raw_len = raw_arr.map_or(0, Vec::len) as u64;
                let batch: Vec<Track> = raw_arr
                    .map(|a| a.iter().filter_map(parse::cloud_track).collect())
                    .unwrap_or_default();
                tracks.extend(batch);
                let has_more = v["hasMore"].as_bool().unwrap_or(false);
                offset = offset.saturating_add(raw_len);
                if !has_more || raw_len == 0 || (total > 0 && offset >= total) {
                    break;
                }
            }
            let uid = self.user_id.lock().clone();
            let summary = PlaylistSummary {
                id: CLOUD_PLAYLIST_ID.to_string(),
                name: t!("home.cloud_disk").into_owned(),
                cover_url: tracks.iter().find_map(|t| t.album.cover_url.clone()),
                play_count: 0,
                track_count: tracks.len() as u64,
                creator: uid.map(|id| UserProfile {
                    id,
                    nickname: t!("fallback.netease_user").into_owned(),
                    avatar_url: None,
                }),
                is_liked: false,
            };
            return Ok(Playlist {
                summary,
                description: Some(t!("home.cloud_disk_desc").into_owned()),
                tracks,
            });
        }
        let id = require_numeric_id(id, "playlist")?;
        let v = self
            .weapi(
                "/v6/playlist/detail",
                json!({ "id": id, "n": 100000, "s": 8 }),
            )
            .await?;
        let p = &v["playlist"];
        let summary =
            parse::playlist(p).ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;
        let mut tracks = parse::tracks(&p["tracks"]);
        let ids: Vec<String> = p["trackIds"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| parse::id(&t["id"])).collect())
            .unwrap_or_default();
        if ids.len() > tracks.len() {
            tracks = self.song_details(&ids).await?;
        }
        Ok(Playlist {
            summary,
            description: p["description"].as_str().map(str::to_string),
            tracks,
        })
    }

    async fn hot_searches(&self) -> Result<Vec<String>> {
        let v = self.weapi("/hotsearchlist/get", json!({})).await?;
        let words = v["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["searchWord"].as_str());
        Ok(mono_core::clean_keywords(words, 10))
    }

    async fn search_suggestions(&self, keyword: &str) -> Result<Vec<String>> {
        let data = json!({ "s": keyword });
        // eapi when the web endpoint is explicitly rejected by risk control.
        let v = match self.weapi("/search/suggest/keyword", data.clone()).await {
            Err(e) if is_api_code(&e, &[-460, -462]) => {
                self.eapi("/search/suggest/keyword", data).await?
            }
            other => other?,
        };
        let words = v["result"]["allMatch"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["keyword"].as_str());
        Ok(mono_core::clean_keywords(words, 10))
    }

    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        offset: u32,
        limit: u32,
    ) -> Result<SearchPage> {
        let ty = match kind {
            SearchKind::Tracks => 1,
            SearchKind::Albums => 10,
            SearchKind::Artists => 100,
            SearchKind::Playlists => 1000,
        };
        // weapi `/cloudsearch/get/web` is rejected (50000005); the desktop
        // client's eapi endpoint works.
        let v = self
            .eapi(
                "/cloudsearch/pc",
                json!({ "s": keyword, "type": ty, "limit": limit, "offset": offset, "total": true }),
            )
            .await?;
        let r = &v["result"];
        let count = |k: &str| r[k].as_u64().unwrap_or(0);
        Ok(match kind {
            SearchKind::Tracks => SearchPage {
                total: count("songCount"),
                results: SearchResults::Tracks(parse::tracks(&r["songs"])),
            },
            SearchKind::Albums => SearchPage {
                total: count("albumCount"),
                results: SearchResults::Albums(parse::albums(&r["albums"])),
            },
            SearchKind::Artists => SearchPage {
                total: count("artistCount"),
                results: SearchResults::Artists(parse::artists(&r["artists"])),
            },
            SearchKind::Playlists => SearchPage {
                total: count("playlistCount"),
                results: SearchResults::Playlists(parse::playlists(&r["playlists"])),
            },
        })
    }

    async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        let id = require_numeric_id(id, "album")?;
        let v = self.weapi(&format!("/v1/album/{id}"), json!({})).await?;
        let album = parse::album(&v["album"])
            .ok_or_else(|| anyhow!(t!("error.album_missing").into_owned()))?;
        Ok((album, parse::tracks(&v["songs"])))
    }

    async fn artist(&self, id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        let id = require_numeric_id(id, "artist")?;
        let v = self.weapi(&format!("/v1/artist/{id}"), json!({})).await?;
        let artist = parse::artist(&v["artist"])
            .ok_or_else(|| anyhow!(t!("error.artist_missing").into_owned()))?;
        Ok((artist, parse::tracks(&v["hotSongs"])))
    }

    async fn artist_albums(&self, id: &str) -> Result<Vec<AlbumSummary>> {
        let id = require_numeric_id(id, "artist")?;
        let v = self
            .weapi(
                &format!("/artist/albums/{id}"),
                json!({ "limit": 500, "offset": 0, "total": true }),
            )
            .await?;
        Ok(parse::albums(&v["hotAlbums"]))
    }

    async fn stream(&self, track_id: &str, quality: Quality) -> Result<PlaybackRoute> {
        let ids = json_id_list(track_id, "track")?;
        let level = match quality {
            Quality::Standard => "standard",
            Quality::Higher => "exhigh",
            Quality::Lossless => "lossless",
            Quality::HiRes => "hires",
        };
        let v = self
            .eapi(
                "/song/enhance/player/url/v1",
                json!({ "ids": ids, "level": level, "encodeType": "flac" }),
            )
            .await?;
        let d = &v["data"][0];
        let url = d["url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .ok_or_else(|| anyhow!(t!("error.no_source").into_owned()))?;
        // `expi`: seconds the signed CDN URL stays valid (usually 1200).
        let expires_at = d["expi"]
            .as_u64()
            .filter(|&s| s > 0)
            .map(|s| now_ms() + s * 1000);
        Ok(PlaybackRoute::Stream(StreamSource {
            url: url.to_string(),
            expires_at,
            bitrate: d["br"].as_u64().unwrap_or(0),
            size: d["size"].as_u64().unwrap_or(0),
            format: d["type"].as_str().unwrap_or("mp3").to_lowercase(),
            trial: !d["freeTrialInfo"].is_null(),
            quality: match d["level"].as_str() {
                Some("standard") => Some(Quality::Standard),
                Some("higher" | "exhigh") => Some(Quality::Higher),
                Some("lossless") => Some(Quality::Lossless),
                Some("hires" | "jyeffect" | "sky" | "jymaster") => Some(Quality::HiRes),
                _ => None,
            },
            headers: Vec::new(),
            range_start_ms: None,
            range_end_ms: None,
            duration_ms: None,
            gain_mb: d["gain"]
                .as_f64()
                .filter(|g| *g != 0.0 || !d["peak"].is_null())
                .and_then(|g| {
                    mono_core::replay_gain_mb(g as f32, d["peak"].as_f64().map(|p| p as f32))
                }),
            ..Default::default()
        }))
    }

    async fn track_qualities(&self, track_id: &str) -> Result<Vec<Quality>> {
        let track_id = require_numeric_id(track_id, "track")?;
        let c = serde_json::to_string(&[json!({ "id": track_id })])?;
        let v = self.weapi("/v3/song/detail", json!({ "c": c })).await?;
        // `plLevel`: the best level this account may play for this song.
        let max = match v["privileges"][0]["plLevel"].as_str().unwrap_or("none") {
            "standard" => Some(Quality::Standard),
            "higher" | "exhigh" => Some(Quality::Higher),
            "lossless" => Some(Quality::Lossless),
            "hires" | "jyeffect" | "sky" | "jymaster" => Some(Quality::HiRes),
            _ => None,
        };
        Ok(max.map(Quality::up_to).unwrap_or_default())
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let track_id = require_numeric_id(track_id, "track")?;
        // Request desktop eapi `/song/lyric/v1` first so we get word-by-word YRC
        // lyrics when available; fall back to the public LRC endpoint otherwise.
        if let Ok(v) = self
            .eapi(
                "/song/lyric/v1",
                json!({
                    "id": track_id,
                    "cp": false,
                    "tv": 0,
                    "lv": 0,
                    "rv": 0,
                    "kv": 0,
                    "yv": 0,
                    "ytv": 0,
                    "yrv": 0,
                }),
            )
            .await
        {
            let yrc = v["yrc"]["lyric"].as_str().filter(|s| !s.trim().is_empty());
            let ytr = v["ytlrc"]["lyric"]
                .as_str()
                .filter(|s| !s.trim().is_empty());
            let tr = v["tlyric"]["lyric"]
                .as_str()
                .filter(|s| !s.trim().is_empty());
            let yrm = v["yromalrc"]["lyric"]
                .as_str()
                .filter(|s| !s.trim().is_empty());
            let rm = v["romalrc"]["lyric"]
                .as_str()
                .filter(|s| !s.trim().is_empty());
            if let Some(yrc) = yrc {
                let parsed = Lyrics::from_yrc(yrc, ytr.or(tr)).with_romaji(yrm.or(rm));
                if !parsed.is_empty() {
                    return Ok(parsed);
                }
            }
            let lrc = v["lrc"]["lyric"].as_str().unwrap_or_default();
            if !lrc.trim().is_empty() {
                return Ok(Lyrics::from_lrc(lrc, tr).with_romaji(rm));
            }
        }

        let resp = self
            .http
            .get("https://music.163.com/api/song/lyric")
            .query(&[
                ("id", track_id),
                ("lv", "-1"),
                ("tv", "-1"),
                ("rv", "-1"),
                ("kv", "-1"),
            ])
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://music.163.com")
            .header(header::COOKIE, self.cookie_header(&[("os", "pc")]))
            .send()
            .await?;
        let v = self.read_json(resp).await?;
        let lrc = v["lrc"]["lyric"].as_str().unwrap_or_default();
        let tr = v["tlyric"]["lyric"]
            .as_str()
            .filter(|s| !s.trim().is_empty());
        let rm = v["romalrc"]["lyric"]
            .as_str()
            .filter(|s| !s.trim().is_empty());
        Ok(Lyrics::from_lrc(lrc, tr).with_romaji(rm))
    }

    async fn liked_track_ids(&self, user_id: &str) -> Result<Vec<String>> {
        let user_id = require_numeric_id(user_id, "user")?;
        let v = self
            .weapi("/song/like/get", json!({ "uid": user_id }))
            .await?;
        Ok(v["ids"]
            .as_array()
            .map(|a| a.iter().filter_map(parse::id).collect())
            .unwrap_or_default())
    }

    async fn set_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        let track_id = require_numeric_id(track_id, "track")?;
        // weapi `/radio/like` is rejected by risk control (-460); the desktop
        // client's eapi `/song/like` works and needs the user id.
        let cached = self.user_id.lock().clone();
        let uid = match cached {
            Some(uid) => uid,
            None => self
                .current_user()
                .await?
                .map(|u| u.id)
                .ok_or_else(|| anyhow!(t!("error.login_required_simple").into_owned()))?,
        };
        self.eapi(
            "/song/like",
            json!({ "trackId": track_id, "userid": uid, "like": liked }),
        )
        .await?;
        Ok(())
    }

    async fn set_playlist_subscribed(&self, playlist_id: &str, subscribed: bool) -> Result<()> {
        let playlist_id = require_numeric_id(playlist_id, "playlist")?;
        let action = if subscribed {
            "subscribe"
        } else {
            "unsubscribe"
        };
        self.write(&format!("/playlist/{action}"), json!({ "id": playlist_id }))
            .await?;
        Ok(())
    }

    async fn create_playlist(&self, name: &str) -> Result<PlaylistSummary> {
        let name = name.trim();
        if name.is_empty() {
            bail!(t!("error.playlist_name_empty").into_owned());
        }
        let v = self
            .write(
                "/playlist/create",
                json!({ "name": name, "privacy": 0, "type": "NORMAL" }),
            )
            .await?;
        if let Some(pl) = parse::playlist(&v["playlist"]) {
            return Ok(pl);
        }
        let id = parse::id(&v["id"])
            .ok_or_else(|| anyhow!(t!("error.create_playlist_no_id").into_owned()))?;
        let uid = self.user_id.lock().clone();
        Ok(PlaylistSummary {
            id,
            name: name.to_string(),
            cover_url: None,
            play_count: 0,
            track_count: 0,
            creator: uid.map(|id| UserProfile {
                id,
                nickname: String::new(),
                avatar_url: None,
            }),
            is_liked: false,
        })
    }

    async fn add_to_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        let playlist_id = require_numeric_id(playlist_id, "playlist")?;
        let track_ids = json_id_list(track_id, "track")?;
        let res = self
            .write(
                "/playlist/tracks",
                json!({
                    "op": "add",
                    "pid": playlist_id,
                    "trackIds": track_ids,
                    "imme": "true",
                }),
            )
            .await;
        match res {
            Ok(v) => {
                // eapi sometimes wraps inner status in `body.code`.
                let inner = if v["body"].is_object() && !v["body"]["code"].is_null() {
                    v["body"]["code"]
                        .as_i64()
                        .ok_or_else(|| anyhow!("NetEase API response invalid body.code"))?
                } else {
                    200
                };
                if inner == 502 {
                    bail!(t!("error.already_in_playlist").into_owned());
                }
                if inner != 200 {
                    let msg = v["body"]["message"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| t!("error.add_failed").into_owned());
                    bail!(t!("error.api_inner", code = inner, msg = msg).into_owned());
                }
                Ok(())
            }
            Err(e) if is_api_code(&e, &[502]) => {
                bail!(t!("error.already_in_playlist").into_owned())
            }
            Err(e) => Err(e),
        }
    }

    async fn remove_from_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        let playlist_id = require_numeric_id(playlist_id, "playlist")?;
        let track_ids = json_id_list(track_id, "track")?;
        self.write(
            "/playlist/tracks",
            json!({
                "op": "del",
                "pid": playlist_id,
                "trackIds": track_ids,
                "imme": "true",
            }),
        )
        .await?;
        Ok(())
    }

    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        let v = self
            .weapi(
                "/album/sublist",
                json!({ "limit": 1000, "offset": 0, "total": true }),
            )
            .await?;
        Ok(parse::albums(&v["data"]))
    }

    async fn set_album_saved(&self, album_id: &str, saved: bool) -> Result<()> {
        let album_id = require_numeric_id(album_id, "album")?;
        let action = if saved { "sub" } else { "unsub" };
        self.write(&format!("/album/{action}"), json!({ "id": album_id }))
            .await?;
        Ok(())
    }

    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        let v = self
            .weapi(
                "/artist/sublist",
                json!({ "limit": 1000, "offset": 0, "total": true }),
            )
            .await?;
        Ok(parse::artists(&v["data"]))
    }

    async fn set_artist_followed(&self, artist_id: &str, followed: bool) -> Result<()> {
        let artist_id = require_numeric_id(artist_id, "artist")?;
        let artist_ids = json_id_list(artist_id, "artist")?;
        let action = if followed { "sub" } else { "unsub" };
        self.write(
            &format!("/artist/{action}"),
            json!({ "artistId": artist_id, "artistIds": artist_ids }),
        )
        .await?;
        Ok(())
    }

    async fn track_like_count(&self, track_id: &str) -> Result<(u64, String)> {
        let track_id = require_numeric_id(track_id, "track")?;
        let v = self
            .weapi("/song/red/count", json!({ "songId": track_id }))
            .await?;
        let count = v["data"]["count"].as_u64().unwrap_or(0);
        let desc = v["data"]["countDesc"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| mono_core::format_compact(count));
        Ok((count, desc))
    }

    async fn comments(&self, track_id: &str, offset: u32, limit: u32) -> Result<CommentPage> {
        let track_id = require_numeric_id(track_id, "track")?;
        let v = self
            .weapi(
                &format!("/v1/resource/comments/R_SO_4_{track_id}"),
                json!({ "rid": track_id, "limit": limit, "offset": offset, "beforeTime": 0 }),
            )
            .await?;
        Ok(CommentPage {
            total: v["total"].as_u64().unwrap_or(0),
            hot: if offset == 0 {
                parse::comments(&v["hotComments"])
            } else {
                Vec::new()
            },
            comments: parse::comments(&v["comments"]),
            has_more: v["more"].as_bool().unwrap_or(false),
        })
    }

    async fn set_comment_liked(&self, track_id: &str, comment_id: &str, liked: bool) -> Result<()> {
        let track_id = require_numeric_id(track_id, "track")?;
        let comment_id = require_numeric_id(comment_id, "comment")?;
        let action = if liked { "like" } else { "unlike" };
        self.write(
            &format!("/v1/comment/{action}"),
            json!({ "threadId": format!("R_SO_4_{track_id}"), "commentId": comment_id }),
        )
        .await?;
        Ok(())
    }

    async fn post_comment(&self, track_id: &str, content: &str) -> Result<Comment> {
        let track_id = require_numeric_id(track_id, "track")?;
        let v = self
            .write(
                "/resource/comments/add",
                json!({ "threadId": format!("R_SO_4_{track_id}"), "content": content }),
            )
            .await?;
        parse::comment(&v["comment"])
            .ok_or_else(|| anyhow!(t!("error.comment_post_failed").into_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn serve_once(status: &'static str, headers: &'static str, body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req).await;
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&body).await;
        });
        format!("http://{addr}/test")
    }

    #[test]
    fn check_code_requires_integer_and_uses_typed_error() {
        assert!(check_code(&json!({}), "/x").is_err());
        assert!(check_code(&json!({ "code": "200" }), "/x").is_err());
        assert!(check_code(&json!({ "code": 200 }), "/x").is_ok());
        assert!(check_code(&json!({ "code": 801 }), "/x").is_ok());

        let err = check_code(&json!({ "code": -460, "msg": "blocked" }), "/x").unwrap_err();
        assert!(is_api_code(&err, &[-460, -462]));
        assert!(!is_api_code(&err, &[502]));

        let page = "https://st.music.163.com/encrypt-pages?verifyId=1";
        let answer = |url: &str| json!({ "code": -462, "data": { "url": url } });
        assert_eq!(verification_url(&answer(page)).as_deref(), Some(page));
        assert_eq!(
            verification_url(&answer("https://evil.com/.music.163.com")),
            None
        );
        assert_eq!(verification_url(&answer("http://st.music.163.com/x")), None);
        assert_eq!(verification_url(&json!({ "code": 200 })), None);
        let fuzzy = anyhow!("timeout after -46ms, gateway 502");
        assert!(!is_api_code(&fuzzy, &[-460, -462]));
        assert!(!is_api_code(&fuzzy, &[502]));
    }

    #[test]
    fn login_result_requires_integer_code() {
        assert!(login_result(&json!({})).is_err());
        assert!(login_result(&json!({ "code": "200" })).is_err());
        assert!(login_result(&json!({ "code": 200 })).is_ok());
        assert!(login_result(&json!({ "code": 502 })).is_err());
    }

    #[test]
    fn numeric_id_and_json_list_validation() {
        assert_eq!(require_numeric_id("12345", "track").unwrap(), "12345");
        assert_eq!(json_id_list("12345", "track").unwrap(), r#"["12345"]"#);
        for bad in ["", "12a", "1/2", "1?x=1", "1&b=2", "1,2", "1]", "../1"] {
            assert!(
                require_numeric_id(bad, "track").is_err(),
                "expected err for {bad}"
            );
        }
    }

    #[test]
    fn cookies_clear_and_import_are_validated() {
        let p = NetEaseProvider::new();
        p.absorb_cookie_str("MUSIC_U=abc123; Path=/");
        assert!(p.is_logged_in());
        p.absorb_cookie_str("MUSIC_U=deleted; Path=/");
        assert!(!p.is_logged_in());
        p.absorb_cookie_str("MUSIC_U=xyz; Path=/");
        p.absorb_cookie_str("MUSIC_U=; Max-Age=0; Path=/");
        assert!(!p.is_logged_in());

        p.import_session(
            r#"{"MUSIC_U":"good_val","EVIL":"x","__csrf":"bad\r\nval","MUSIC_R_T":"a;b"}"#,
        );
        assert_eq!(p.cookie("MUSIC_U").as_deref(), Some("good_val"));
        assert!(p.cookie("EVIL").is_none());
        assert!(p.cookie("__csrf").is_none());
        assert!(p.cookie("MUSIC_R_T").is_none());
    }

    #[tokio::test]
    async fn read_json_rejects_http_error_and_oversized_body() {
        let p = NetEaseProvider::new();
        let url_500 = serve_once("500 Internal Server Error", "", b"{}".to_vec()).await;
        let resp = p.http.get(&url_500).send().await.unwrap();
        assert!(p.read_json(resp).await.is_err());

        let url_429 = serve_once(
            "429 Too Many Requests",
            "Retry-After: 5\r\n",
            b"{}".to_vec(),
        )
        .await;
        let resp = p.http.get(&url_429).send().await.unwrap();
        let err = p.read_json(resp).await.unwrap_err().to_string();
        assert!(err.contains("429") && err.contains("retry-after: 5"));

        let url_big = serve_once("200 OK", "", vec![b'a'; 1024]).await;
        let resp = p.http.get(&url_big).send().await.unwrap();
        assert!(read_body_limited(resp, 128).await.is_err());
    }
}
