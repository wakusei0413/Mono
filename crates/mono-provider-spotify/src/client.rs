//! HTTP side of the Spotify provider:
//! - Cross-platform OAuth 2.0 PKCE session (`access_token`, `refresh_token`,
//!   account tier detection via `/v1/me`) + `client-token` for Pathfinder.
//! - Legacy `.spotify.com` web cookies (`sp_dc`) kept for backward compatibility
//!   with existing saved sessions and metadata-only browsing.
//! - GraphQL ("pathfinder") calls with persisted-query hashes auto-refreshed
//!   from the live web-player bundle on HTTP 412.

use std::collections::{BTreeMap, HashMap};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use mono_core::{Database, LoginChallenge, UserProfile, now_ms};
use parking_lot::Mutex;
use rand::RngCore;
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Spotify Desktop / Keymaster public OAuth Client ID used by librespot.
pub const OAUTH_CLIENT_ID: &str = "65b708073fc0480ea92a077233ca87bd";
pub const OAUTH_AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
pub const OAUTH_TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
pub const OAUTH_DEFAULT_PORT: u16 = 8898;
pub const OAUTH_SCOPES: &[&str] = &[
    "streaming",
    "user-read-private",
    "user-library-read",
    "user-library-modify",
    "playlist-read-private",
    "playlist-read-collaborative",
    "user-follow-read",
    "user-follow-modify",
];

/// Any public embed page carries a session token for the cookie's account.
const TOKEN_PAGE: &str = "https://open.spotify.com/embed/track/4uLU6hMCjMI75M1A2tKUQC";
const PATHFINDER: &str = "https://api-partner.spotify.com/pathfinder/v2/query";
const WEB_PLAYER: &str = "https://open.spotify.com/";
const ME_URL: &str = "https://api.spotify.com/v1/me";
const OPS_KV_KEY: &str = "spotify_ops";
/// Don't re-scan the web-player bundle more often than this.
const OPS_REFRESH_GAP: Duration = Duration::from_secs(600);
/// Cache `client-token` for up to 1 hour.
const CLIENT_TOKEN_TTL_MS: u64 = 60 * 60 * 1000;

/// Persisted-query hashes of the operations Mono uses, as shipped by the web
/// player when this was written. Refreshed from the live bundle on 412 (or on
/// first call when the built-in hash is `None`).
const BUILTIN_OPS: &[(&str, Option<&str>)] = &[
    (
        "searchTracks",
        Some("b02683192a98dde7966b5e6655a79eeb62713eab703eda9902c932818dd52751"),
    ),
    (
        "searchPlaylists",
        Some("d520014e748f9ea44f7707d8df1819867ac1205e8b7f3e28f22fe5fc858921b1"),
    ),
    (
        "searchAlbums",
        Some("202cb3305e31e5a0767ba7925f28bd728cf8f8b0217e6da43909056071cd70e9"),
    ),
    (
        "searchArtists",
        Some("7bf95d754fdbe32c8b161fbbe54d1ae50974900df4dce4c8f1afcbcad153224d"),
    ),
    (
        "searchSuggestions",
        Some("f244254b94c0e824d458ac216e0f8406a73f2f69a9ff52831a2f78fa774ff6ce"),
    ),
    (
        "profileAttributes",
        Some("08ffb4730af3746e04a8301396f20875dbbce10c75243803091a9274eacc8ac0"),
    ),
    (
        "libraryV3",
        Some("390c78e5b951029bad359785e69b07b536a509c581cbcd0aded5e5067f187455"),
    ),
    (
        "fetchLibraryTracks",
        Some("087278b20b743578a6262c2b0b4bcd20d879c503cc359a2285baf083ef944240"),
    ),
    (
        "fetchPlaylist",
        Some("21ea11a6ac75a5f3e01fd365d29c18e0a4a8b7dc09f89bbb5d73910190c6acaf"),
    ),
    (
        "getAlbum",
        Some("0b6ce3511e1b02e4a40fa95440f992acbe85080eb308af9194322d708fc1914f"),
    ),
    (
        "queryArtistOverview",
        Some("eafb1620d783ece118e72fbfede2b0064483e029d3c1aafafa1c2de0e25a89e7"),
    ),
    (
        "queryArtistDiscographyAll",
        Some("5e07d323febb57b4a56a42abbf781490e58764aa45feb6e3dc0591564fc56599"),
    ),
    (
        "home",
        Some("5fb7da7a03ee2776c0670856609cb85a189a3cecc36cc160b91cde79063b9cf1"),
    ),
    // Library mutation hashes are resolved dynamically from the live web-player
    // bundle on first write so `addToLibrary` and `removeFromLibrary` can never
    // accidentally invoke a mismatched persisted mutation.
    ("addToLibrary", None),
    ("removeFromLibrary", None),
    (
        "areEntitiesInLibrary",
        Some("134337999233cc6fdd6b1e6dbf94841409f04a946c5c7b744b09ba0dfe5a85ed"),
    ),
];

/// Web-player chunks that hold the lazily loaded operations we need.
const OP_CHUNKS: &[&str] = &[
    "xpui-routes-search",
    "xpui-routes-artist",
    "xpui-routes-playlist",
    "xpui-routes-collection",
    "xpui-routes-album",
];

// ---------------------------------------------------------------- session

/// Cross-platform OAuth 2.0 PKCE session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthSession {
    pub access_token: String,
    pub refresh_token: String,
    /// Unix milliseconds when `access_token` expires.
    #[serde(default)]
    pub expires_at: u64,
    /// `Some(true)` = Premium, `Some(false)` = Free/Open, `None` = unknown.
    #[serde(default)]
    pub is_premium: Option<bool>,
}

/// Persisted Spotify session: cross-platform OAuth PKCE tokens and/or legacy
/// `.spotify.com` browser cookies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpotifySession {
    #[serde(default)]
    pub cookies: BTreeMap<String, String>,
    #[serde(default)]
    pub oauth: Option<OAuthSession>,
}

impl SpotifySession {
    pub fn has_oauth(&self) -> bool {
        self.oauth
            .as_ref()
            .is_some_and(|o| !o.refresh_token.is_empty() || !o.access_token.is_empty())
    }

    pub fn has_cookie(&self) -> bool {
        self.cookies.get("sp_dc").is_some_and(|v| !v.is_empty())
    }

    pub fn is_valid(&self) -> bool {
        self.has_oauth() || self.has_cookie()
    }

    pub fn cookie_header(&self) -> String {
        self.cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Accepts a `Cookie:` header / `k=v; k=v` string, a cURL command, a
    /// Cookie-Editor JSON export or a Netscape cookies.txt. Only Spotify's own
    /// `sp_*` cookies are kept.
    pub fn parse(raw: &str) -> Result<Self> {
        let mut cookies = mono_core::parse_cookie_input(raw);
        cookies.retain(|k, _| k.starts_with("sp_"));
        let s = Self {
            cookies,
            oauth: None,
        };
        if !s.has_cookie() {
            bail!(t!("client.no_sp_dc").into_owned());
        }
        Ok(s)
    }
}

// ---------------------------------------------------------------- OAuth PKCE

fn random_urlsafe(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

fn pick_callback_port() -> u16 {
    if TcpListener::bind(("127.0.0.1", OAUTH_DEFAULT_PORT)).is_ok() {
        return OAUTH_DEFAULT_PORT;
    }
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(OAUTH_DEFAULT_PORT)
}

/// Build an OAuth 2.0 Authorization Code + PKCE challenge for Spotify.
pub fn build_oauth_challenge() -> LoginChallenge {
    let port = pick_callback_port();
    let redirect_uri = format!("http://127.0.0.1:{port}/login");
    let verifier = random_urlsafe(64);
    let digest = Sha256::digest(verifier.as_bytes());
    let code_challenge = URL_SAFE_NO_PAD.encode(digest);
    let state = random_urlsafe(24);
    let scope = OAUTH_SCOPES.join(" ");

    let mut url = Url::parse(OAUTH_AUTHORIZE_URL).expect("valid spotify authorize url");
    url.query_pairs_mut()
        .append_pair("client_id", OAUTH_CLIENT_ID)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &code_challenge)
        .append_pair("state", &state)
        .append_pair("scope", &scope);

    LoginChallenge::OAuth {
        authorize_url: url.into(),
        redirect_uri,
        state,
        verifier,
    }
}

/// Extract `(code, optional_state)` from either a raw authorization code or a
/// full redirected callback URL (`http://127.0.0.1:8898/login?code=...&state=...`).
pub fn parse_oauth_input(input: &str) -> Result<(String, Option<String>)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        bail!(t!("login.oauth_missing_code").into_owned());
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let url = Url::parse(trimmed)
            .map_err(|_| anyhow!(t!("login.oauth_missing_code").into_owned()))?;
        let mut code = None;
        let mut state = None;
        for (k, v) in url.query_pairs() {
            if k == "code" && !v.is_empty() {
                code = Some(v.into_owned());
            } else if k == "state" && !v.is_empty() {
                state = Some(v.into_owned());
            } else if k == "error" && !v.is_empty() {
                bail!(t!("login.oauth_exchange_failed", detail = v).into_owned());
            }
        }
        let code = code.ok_or_else(|| anyhow!(t!("login.oauth_missing_code").into_owned()))?;
        return Ok((code, state));
    }
    Ok((trimmed.to_string(), None))
}

/// Build a `librespot_core::SessionConfig` that inherits system/env HTTP proxy.
pub fn librespot_session_config() -> librespot_core::SessionConfig {
    librespot_core::SessionConfig {
        proxy: detect_proxy_url(),
        ..Default::default()
    }
}

fn detect_proxy_url() -> Option<Url> {
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty()
                && let Some(u) = parse_proxy_string(trimmed)
            {
                return Some(u);
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(u) = detect_windows_system_proxy() {
            return Some(u);
        }
    }
    None
}

fn parse_proxy_string(raw: &str) -> Option<Url> {
    if raw.contains("://") {
        Url::parse(raw).ok()
    } else {
        Url::parse(&format!("http://{raw}")).ok()
    }
}

#[cfg(windows)]
fn detect_windows_system_proxy() -> Option<Url> {
    use windows_registry::CURRENT_USER;
    let key = CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    let enabled: u32 = key.get_u32("ProxyEnable").ok()?;
    if enabled == 0 {
        return None;
    }
    let server: String = key.get_string("ProxyServer").ok()?;
    let trimmed = server.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Windows ProxyServer can be either `host:port` or `http=a:1;https=b:2`.
    if trimmed.contains('=') {
        let mut fallback = None;
        for part in trimmed.split(';') {
            if let Some((proto, addr)) = part.split_once('=') {
                let proto = proto.trim().to_ascii_lowercase();
                let addr = addr.trim();
                if proto == "https" {
                    return parse_proxy_string(addr);
                }
                if proto == "http" && fallback.is_none() {
                    fallback = parse_proxy_string(addr);
                }
            }
        }
        return fallback;
    }
    parse_proxy_string(trimmed)
}

// ---------------------------------------------------------------- token

#[derive(Debug, Clone)]
struct EmbedToken {
    value: String,
    expires_at: u64,
    anonymous: bool,
    /// Cookie header the token was issued for; a new login invalidates it.
    cookie: String,
}

#[derive(Debug, Clone)]
struct CachedClientToken {
    value: String,
    expires_at: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct OpsCache {
    fetched_at: u64,
    ops: HashMap<String, String>,
}

pub struct Client {
    http: reqwest::Client,
    pub session: Mutex<SpotifySession>,
    embed_token: tokio::sync::Mutex<Option<EmbedToken>>,
    oauth_lock: tokio::sync::Mutex<()>,
    client_token: tokio::sync::Mutex<Option<CachedClientToken>>,
    ops: Mutex<HashMap<String, String>>,
    ops_refresh: tokio::sync::Mutex<Option<Instant>>,
    pub health: mono_core::SessionHealth,
}

impl Client {
    pub fn new() -> Self {
        let mut ops: HashMap<String, String> = BUILTIN_OPS
            .iter()
            .filter_map(|(k, v)| v.map(|h| (k.to_string(), h.to_string())))
            .collect();
        if let Some(mut cached) = Database::shared().kv_get::<OpsCache>(OPS_KV_KEY) {
            // Drop any legacy collided mutation hashes so they are re-scanned cleanly.
            if let (Some(add_h), Some(rem_h)) = (
                cached.ops.get("addToLibrary"),
                cached.ops.get("removeFromLibrary"),
            ) && add_h == rem_h
            {
                cached.ops.remove("addToLibrary");
                cached.ops.remove("removeFromLibrary");
            }
            ops.extend(cached.ops);
        }
        Self {
            http: reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .timeout(Duration::from_secs(20))
                .pool_max_idle_per_host(2)
                .pool_idle_timeout(Duration::from_secs(30))
                .build()
                .expect("http client"),
            session: Mutex::new(SpotifySession::default()),
            embed_token: tokio::sync::Mutex::new(None),
            oauth_lock: tokio::sync::Mutex::new(()),
            client_token: tokio::sync::Mutex::new(None),
            ops: Mutex::new(ops),
            ops_refresh: tokio::sync::Mutex::new(None),
            health: mono_core::SessionHealth::default(),
        }
    }

    pub fn is_logged_in(&self) -> bool {
        self.session.lock().is_valid()
    }

    pub fn has_oauth(&self) -> bool {
        self.session.lock().has_oauth()
    }

    pub fn cached_is_premium(&self) -> Option<bool> {
        self.session
            .lock()
            .oauth
            .as_ref()
            .and_then(|o| o.is_premium)
    }

    /// Exchange an OAuth PKCE authorization code for an access + refresh token.
    pub async fn exchange_oauth_code(
        &self,
        redirect_uri: &str,
        verifier: &str,
        code: &str,
    ) -> Result<OAuthSession> {
        let resp = self
            .http
            .post(OAUTH_TOKEN_URL)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", redirect_uri),
                ("client_id", OAUTH_CLIENT_ID),
                ("code_verifier", verifier),
            ])
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            let detail = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v["error_description"]
                        .as_str()
                        .or_else(|| v["error"].as_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
            bail!(t!("login.oauth_exchange_failed", detail = detail).into_owned());
        }
        let v: Value = serde_json::from_str(&text)?;
        let access_token = v["access_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!(t!("client.no_token").into_owned()))?
            .to_string();
        let refresh_token = v["refresh_token"].as_str().unwrap_or_default().to_string();
        let expires_in = v["expires_in"].as_u64().unwrap_or(3600);
        Ok(OAuthSession {
            access_token,
            refresh_token,
            expires_at: now_ms() + expires_in * 1000,
            is_premium: None,
        })
    }

    /// Return a valid OAuth access token, refreshing with `refresh_token` when
    /// expired (or when `force` is true).
    pub async fn oauth_access_token(&self, force: bool) -> Result<String> {
        let _guard = self.oauth_lock.lock().await;
        let current = self.session.lock().oauth.clone();
        let Some(oauth) = current else {
            bail!(t!("error.oauth_required").into_owned());
        };
        if !force && !oauth.access_token.is_empty() && oauth.expires_at > now_ms() + 60_000 {
            return Ok(oauth.access_token);
        }
        if oauth.refresh_token.is_empty() {
            if !oauth.access_token.is_empty() && !force {
                return Ok(oauth.access_token);
            }
            return Err(self.health.expired(t!("client.expired").into_owned()));
        }
        let resp = self
            .http
            .post(OAUTH_TOKEN_URL)
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", oauth.refresh_token.as_str()),
                ("client_id", OAUTH_CLIENT_ID),
            ])
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if status.as_u16() == 400 || status.as_u16() == 401 {
            return Err(self.health.expired(t!("client.expired").into_owned()));
        }
        if !status.is_success() {
            bail!(
                t!(
                    "client.http_error",
                    op = "oauth_refresh",
                    status = status.as_u16()
                )
                .into_owned()
            );
        }
        let v: Value = serde_json::from_str(&text)?;
        let access_token = v["access_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!(t!("client.no_token").into_owned()))?
            .to_string();
        let refresh_token = v["refresh_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(oauth.refresh_token);
        let expires_in = v["expires_in"].as_u64().unwrap_or(3600);
        let updated = OAuthSession {
            access_token: access_token.clone(),
            refresh_token,
            expires_at: now_ms() + expires_in * 1000,
            is_premium: oauth.is_premium,
        };
        self.session.lock().oauth = Some(updated);
        Ok(access_token)
    }

    /// Fetch the signed-in user's profile and account tier (`product == "premium"`)
    /// from `/v1/me` using the OAuth access token. Always safe for Free accounts.
    pub async fn fetch_oauth_me(&self) -> Result<(Option<UserProfile>, bool)> {
        let mut refreshed = false;
        loop {
            let token = self.oauth_access_token(refreshed).await?;
            let resp = self
                .http
                .get(ME_URL)
                .bearer_auth(&token)
                .header("Accept", "application/json")
                .send()
                .await?;
            let status = resp.status().as_u16();
            if status == 401 && !refreshed {
                refreshed = true;
                continue;
            }
            if status == 401 {
                return Err(self.health.expired(t!("client.expired").into_owned()));
            }
            let text = resp.text().await?;
            if !(200..300).contains(&status) {
                bail!(t!("client.http_error", op = "me", status = status).into_owned());
            }
            let v: Value = serde_json::from_str(&text)?;
            let is_premium = v["product"]
                .as_str()
                .is_some_and(|p| p.eq_ignore_ascii_case("premium"));
            if let Some(o) = self.session.lock().oauth.as_mut() {
                o.is_premium = Some(is_premium);
            }
            let id = v["id"].as_str().unwrap_or_default().to_string();
            let user = (!id.is_empty()).then(|| UserProfile {
                id: id.clone(),
                nickname: v["display_name"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or(id),
                avatar_url: v["images"]
                    .as_array()
                    .and_then(|arr| arr.first())
                    .and_then(|img| img["url"].as_str())
                    .map(str::to_string),
            });
            return Ok((user, is_premium));
        }
    }

    /// Obtain a Spotify `client-token` without connecting a librespot AP session
    /// (safe for both Premium and Free accounts).
    pub async fn client_token(&self) -> Result<String> {
        let mut slot = self.client_token.lock().await;
        if let Some(ct) = slot.as_ref()
            && ct.expires_at > now_ms() + 60_000
        {
            return Ok(ct.value.clone());
        }
        let ephemeral = librespot_core::Session::new(librespot_session_config(), None);
        let value = ephemeral
            .spclient()
            .client_token()
            .await
            .map_err(|e| anyhow!("client-token: {e}"))?;
        *slot = Some(CachedClientToken {
            value: value.clone(),
            expires_at: now_ms() + CLIENT_TOKEN_TTL_MS,
        });
        Ok(value)
    }

    /// A valid access token for the current session (OAuth preferred, legacy
    /// embed cookie fallback).
    pub async fn access_token(&self, force: bool) -> Result<String> {
        if self.has_oauth() {
            return self.oauth_access_token(force).await;
        }
        let mut slot = self.embed_token.lock().await;
        let cookie = self.session.lock().cookie_header();
        if !force
            && let Some(t) = slot.as_ref()
            && t.cookie == cookie
            && t.expires_at > now_ms() + 60_000
        {
            return Ok(t.value.clone());
        }
        let t = self.fetch_embed_token().await?;
        let logged_in = self.session.lock().has_cookie();
        if logged_in && t.anonymous {
            // sp_dc no longer signs in: the web page hands out a guest token.
            return Err(self.health.expired(t!("client.expired").into_owned()));
        }
        let value = t.value.clone();
        *slot = Some(t);
        Ok(value)
    }

    async fn fetch_embed_token(&self) -> Result<EmbedToken> {
        let mut req = self
            .http
            .get(TOKEN_PAGE)
            .header("Accept", "text/html")
            .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8");
        let cookie = self.session.lock().cookie_header();
        if !cookie.is_empty() {
            req = req.header("Cookie", cookie.clone());
        }
        let html = req.send().await?.error_for_status()?.text().await?;
        let data =
            next_data(&html).ok_or_else(|| anyhow!(t!("client.no_session_data").into_owned()))?;
        let s = &data["props"]["pageProps"]["state"]["settings"]["session"];
        let value = s["accessToken"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| anyhow!(t!("client.no_token").into_owned()))?
            .to_string();
        Ok(EmbedToken {
            value,
            expires_at: s["accessTokenExpirationTimestampMs"]
                .as_u64()
                .unwrap_or_else(|| now_ms() + 30 * 60_000),
            anonymous: s["isAnonymous"].as_bool().unwrap_or(true),
            cookie,
        })
    }

    /// Runs a persisted GraphQL operation and returns its `data`.
    pub async fn query(&self, op: &str, variables: Value) -> Result<Value> {
        let mut refreshed_token = false;
        let mut refreshed_ops = false;
        loop {
            let known = self.ops.lock().get(op).cloned();
            let hash = match known {
                Some(h) => h,
                None if !refreshed_ops => {
                    refreshed_ops = true;
                    self.refresh_ops(true).await?;
                    continue;
                }
                None => bail!(t!("client.op_unavailable", op = op).into_owned()),
            };
            let use_oauth = self.has_oauth();
            let token = self.access_token(false).await?;
            let body = json!({
                "variables": variables,
                "operationName": op,
                "extensions": { "persistedQuery": { "version": 1, "sha256Hash": hash } },
            });
            let mut req = self
                .http
                .post(PATHFINDER)
                .bearer_auth(&token)
                .header("app-platform", "WebPlayer")
                .header("Accept", "application/json")
                .header("Accept-Language", "zh-CN")
                .json(&body);
            if use_oauth && let Ok(ct) = self.client_token().await {
                req = req.header("client-token", ct);
            }
            let resp = req.send().await?;
            let status = resp.status().as_u16();
            match status {
                401 if !refreshed_token => {
                    refreshed_token = true;
                    self.access_token(true).await?;
                    continue;
                }
                412 if !refreshed_ops => {
                    log::info!("spotify: query hash for {op} rejected, rescanning web player");
                    refreshed_ops = true;
                    self.refresh_ops(false).await?;
                    continue;
                }
                429 => bail!(t!("client.rate_limited").into_owned()),
                _ => {}
            }
            let text = resp.text().await?;
            if !(200..300).contains(&status) {
                bail!(t!("client.http_error", op = op, status = status).into_owned());
            }
            let mut v: Value = serde_json::from_str(&text)?;
            let data = v["data"].take();
            if data.is_null() {
                let msg = v["errors"][0]["message"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| t!("client.unknown").into_owned());
                bail!(t!("client.error", op = op, msg = msg).into_owned());
            }
            return Ok(data);
        }
    }

    // ------------------------------------------------------------ query hashes

    /// Re-reads operation hashes from the live web-player bundle. `missing`
    /// means an op isn't known at all (always rescan); otherwise a recent scan
    /// is trusted.
    async fn refresh_ops(&self, missing: bool) -> Result<()> {
        let mut last = self.ops_refresh.lock().await;
        if !missing && last.is_some_and(|t| t.elapsed() < OPS_REFRESH_GAP) {
            return Ok(());
        }
        *last = Some(Instant::now());
        let found = self.scan_web_player().await?;
        if found.is_empty() {
            bail!(t!("client.no_web_interface").into_owned());
        }
        let mut ops = self.ops.lock();
        let needed: HashMap<String, String> = BUILTIN_OPS
            .iter()
            .filter_map(|(k, _)| found.get(*k).map(|h| (k.to_string(), h.clone())))
            .collect();
        log::info!("spotify: refreshed {} query hashes", needed.len());
        ops.extend(needed.clone());
        let _ = Database::shared().kv_set(
            OPS_KV_KEY,
            &OpsCache {
                fetched_at: now_ms(),
                ops: needed,
            },
        );
        Ok(())
    }

    async fn scan_web_player(&self) -> Result<HashMap<String, String>> {
        let html = self.get_text(WEB_PLAYER).await?;
        let main = html
            .split('"')
            .find(|s| s.contains("/web-player.") && s.ends_with(".js"))
            .ok_or_else(|| anyhow!(t!("client.no_web_script").into_owned()))?
            .to_string();
        let base = main[..main.rfind('/').unwrap_or(0) + 1].to_string();
        let js = self.get_text(&main).await?;
        let mut ops = HashMap::new();
        scan_ops(&js, &mut ops);
        for chunk in chunk_urls(&js, &base, OP_CHUNKS) {
            if let Ok(body) = self.get_text(&chunk).await {
                scan_ops(&body, &mut ops);
            }
        }
        Ok(ops)
    }

    async fn get_text(&self, url: &str) -> Result<String> {
        Ok(self
            .http
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?)
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

/// The `__NEXT_DATA__` JSON of a Next.js page.
fn next_data(html: &str) -> Option<Value> {
    let start = html.find("id=\"__NEXT_DATA__\"")?;
    let body = &html[start..];
    let open = body.find('>')? + 1;
    let close = body[open..].find("</script>")? + open;
    serde_json::from_str(&body[open..close]).ok()
}

/// Collects `"name","query"|"mutation","<sha256>"` triples from a JS bundle.
fn scan_ops(js: &str, out: &mut HashMap<String, String>) {
    for marker in ["\",\"query\",\"", "\",\"mutation\",\""] {
        let mut from = 0;
        while let Some(i) = js[from..].find(marker) {
            let at = from + i;
            let hash_start = at + marker.len();
            from = hash_start;
            let Some(hash) = js.get(hash_start..hash_start + 64) else {
                continue;
            };
            if !hash.bytes().all(|b| b.is_ascii_hexdigit())
                || js.as_bytes().get(hash_start + 64) != Some(&b'"')
            {
                continue;
            }
            let Some(q) = js[..at].rfind('"') else {
                continue;
            };
            let name = &js[q + 1..at];
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                out.insert(name.to_string(), hash.to_string());
            }
        }
    }
}

/// URLs of the lazily loaded web-player chunks whose names contain one of
/// `wanted`, from webpack's `u.u=e=>""+(({id:"name"})[e]||e)+"."+({id:"hash"})[e]+".js"`.
fn chunk_urls(js: &str, base: &str, wanted: &[&str]) -> Vec<String> {
    let Some(start) = js.find(".u=e=>\"\"+(({") else {
        return Vec::new();
    };
    let rest = &js[start + 13..];
    let Some(names_end) = rest.find("})[e]||e)+\".\"+({") else {
        return Vec::new();
    };
    let names = parse_js_map(&rest[..names_end]);
    let rest = &rest[names_end + 17..];
    let Some(hashes_end) = rest.find("})[e]+\".js\"") else {
        return Vec::new();
    };
    let hashes = parse_js_map(&rest[..hashes_end]);
    names
        .iter()
        .filter(|(_, name)| wanted.iter().any(|w| name.contains(w)))
        .filter_map(|(id, name)| hashes.get(id).map(|h| format!("{base}{name}.{h}.js")))
        .collect()
}

/// `123:"abc",45:"def"` → map.
fn parse_js_map(s: &str) -> HashMap<String, String> {
    s.split(',')
        .filter_map(|kv| {
            let (k, v) = kv.split_once(':')?;
            Some((k.trim().to_string(), v.trim().trim_matches('"').to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cookie_inputs() {
        let s = SpotifySession::parse("sp_dc=abc; sp_key=k; _ga=1").unwrap();
        assert_eq!(s.cookies.len(), 2);
        assert_eq!(s.cookie_header(), "sp_dc=abc; sp_key=k");
        let s = SpotifySession::parse("curl 'https://x' -H 'cookie: sp_t=t; sp_dc=d' -H 'a: b'")
            .unwrap();
        assert_eq!(s.cookies["sp_dc"], "d");
        let s = SpotifySession::parse(r#"[{"name":"sp_dc","value":"j"}]"#).unwrap();
        assert_eq!(s.cookies["sp_dc"], "j");
        assert!(SpotifySession::parse("foo=bar").is_err());
    }

    #[test]
    fn parses_oauth_callback_or_raw_code() {
        let (code, state) =
            parse_oauth_input("http://127.0.0.1:8898/login?code=abc123&state=xyz").unwrap();
        assert_eq!(code, "abc123");
        assert_eq!(state.as_deref(), Some("xyz"));

        let (code, state) = parse_oauth_input("raw_code_only").unwrap();
        assert_eq!(code, "raw_code_only");
        assert_eq!(state, None);

        assert!(parse_oauth_input("http://127.0.0.1:8898/login?error=access_denied").is_err());
    }

    #[test]
    fn scans_ops_and_chunks() {
        let h = "a".repeat(64);
        let js = format!(
            r#"x=new a.l("searchTracks","query","{h}",null);y=new a.l("bad","query","zz");u.u=e=>""+(({{12:"xpui-routes-search",13:"other"}})[e]||e)+"."+({{12:"ab12",13:"cd34"}})[e]+".js""#
        );
        let mut ops = HashMap::new();
        scan_ops(&js, &mut ops);
        assert_eq!(ops.get("searchTracks"), Some(&h));
        assert_eq!(ops.len(), 1);
        assert_eq!(
            chunk_urls(&js, "https://cdn/", &["xpui-routes-search"]),
            vec!["https://cdn/xpui-routes-search.ab12.js".to_string()]
        );
    }

    #[test]
    fn reads_next_data() {
        let html =
            r#"<html><script id="__NEXT_DATA__" type="application/json">{"a":1}</script></html>"#;
        assert_eq!(next_data(html).unwrap()["a"], 1);
    }

    #[test]
    fn builtin_ops_have_unique_hashes() {
        let mut seen = HashMap::new();
        for (name, hash) in BUILTIN_OPS {
            if let Some(h) = hash
                && let Some(prev) = seen.insert(*h, *name)
            {
                panic!("duplicate Spotify builtin op hash between {prev} and {name}: {h}");
            }
        }
    }
}
