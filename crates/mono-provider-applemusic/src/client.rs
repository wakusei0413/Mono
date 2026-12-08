//! Pure-Rust MusicKit API client (`amp-api.music.apple.com`).
//!
//! Compliant MusicKit mode:
//! - Automatically extracts & caches the public MusicKit Web Developer Token
//!   (`iss == "AMPWebPlay"`) from `music.apple.com`'s JS bundle, refreshing it
//!   before expiry or on HTTP 401.
//! - Authenticates user requests with the subscriber's `media-user-token`
//!   (parsed from raw token, Cookie, HTTP headers, Cookie-Editor JSON, or cURL).

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use mono_core::SessionHealth;
use parking_lot::Mutex;
use reqwest::{Method, StatusCode};
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const AMP_API_BASE: &str = "https://amp-api.music.apple.com";
pub const WEB_ORIGIN: &str = "https://music.apple.com";
const WEB_BROWSE_URL: &str = "https://music.apple.com/us/browse";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

/// Refresh the cached Developer Token when less than 1 hour remains.
const DEV_TOKEN_MARGIN_SECS: u64 = 3600;

/// Apple Music returned `40015 Insufficient Privileges` because the signed-in
/// Apple ID has no active Apple Music subscription (or Cloud Library disabled).
#[derive(Debug, Clone, Copy)]
pub struct SubscriptionRequired;

impl fmt::Display for SubscriptionRequired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", t!("error.subscription_required"))
    }
}

impl std::error::Error for SubscriptionRequired {}

pub fn is_subscription_required(err: &anyhow::Error) -> bool {
    err.downcast_ref::<SubscriptionRequired>().is_some()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppleMusicSession {
    pub media_user_token: String,
    #[serde(default)]
    pub developer_token: Option<String>,
    #[serde(default)]
    pub developer_token_exp: u64,
    #[serde(default)]
    pub storefront: Option<String>,
    #[serde(default)]
    pub storefront_name: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub user_avatar: Option<String>,
    #[serde(default)]
    pub has_subscription: bool,
}

pub struct Client {
    http: reqwest::Client,
    session: Mutex<AppleMusicSession>,
    /// Anonymous Developer Token cache (used even when logged out, e.g. smoke tests).
    anon_dev_token: Mutex<(Option<String>, u64)>,
    health: SessionHealth,
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            session: Mutex::new(AppleMusicSession::default()),
            anon_dev_token: Mutex::new((None, 0)),
            health: SessionHealth::default(),
        }
    }

    pub fn health(&self) -> &SessionHealth {
        &self.health
    }

    pub fn is_logged_in(&self) -> bool {
        !self.session.lock().media_user_token.trim().is_empty()
    }

    pub fn export_session(&self) -> Option<String> {
        let s = self.session.lock();
        if s.media_user_token.trim().is_empty() {
            return None;
        }
        serde_json::to_string(&*s).ok()
    }

    pub fn import_session(&self, raw: &str) {
        if let Ok(parsed) = serde_json::from_str::<AppleMusicSession>(raw) {
            if !parsed.media_user_token.trim().is_empty() {
                *self.session.lock() = parsed;
                self.health.reset();
            }
            return;
        }
        // Fallback: accept raw token / cookie / cURL string.
        if let Some(extracted) = extract_tokens(raw) {
            let mut s = self.session.lock();
            s.media_user_token = extracted.media_user_token;
            if let Some(dt) = extracted.developer_token {
                s.developer_token_exp = jwt_exp(&dt).unwrap_or(0);
                s.developer_token = Some(dt);
            }
            self.health.reset();
        }
    }

    pub fn logout(&self) {
        *self.session.lock() = AppleMusicSession::default();
        self.health.reset();
    }

    pub fn set_credentials(&self, raw: &str) -> Result<()> {
        let extracted =
            extract_tokens(raw).ok_or_else(|| anyhow!(t!("client.no_token").into_owned()))?;
        let mut s = self.session.lock();
        *s = AppleMusicSession {
            media_user_token: extracted.media_user_token,
            developer_token_exp: extracted
                .developer_token
                .as_deref()
                .and_then(jwt_exp)
                .unwrap_or(0),
            developer_token: extracted.developer_token,
            ..Default::default()
        };
        self.health.reset();
        Ok(())
    }

    pub fn snapshot(&self) -> AppleMusicSession {
        self.session.lock().clone()
    }

    pub fn update_session<F: FnOnce(&mut AppleMusicSession)>(&self, f: F) {
        f(&mut self.session.lock());
    }

    /// Preferred storefront code (`cn`, `us`, `jp`, ...).
    pub async fn storefront(&self) -> String {
        if let Some(sf) = self.session.lock().storefront.clone()
            && !sf.is_empty()
        {
            return sf;
        }
        if self.is_logged_in()
            && let Ok(sf) = self.fetch_user_storefront().await
        {
            return sf;
        }
        default_storefront().to_string()
    }

    /// Preferred API language tag (`zh-Hans-CN`, `en-US`, ...).
    pub fn language(&self) -> String {
        let ui_locale = rust_i18n::locale();
        if ui_locale.starts_with("zh") {
            return "zh-Hans-CN".to_string();
        }
        if let Some(lang) = self.session.lock().language.clone()
            && !lang.is_empty()
        {
            return lang;
        }
        "en-US".to_string()
    }

    /// Query `/v1/me/storefront` and cache the user's storefront & default language.
    pub async fn fetch_user_storefront(&self) -> Result<String> {
        let data = self.api_get("/v1/me/storefront", &[], true).await?;
        let item = data
            .pointer("/data/0")
            .ok_or_else(|| anyhow!(t!("client.expired").into_owned()))?;
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!(t!("client.expired").into_owned()))?
            .to_lowercase();
        let name = item
            .pointer("/attributes/name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let default_lang = item
            .pointer("/attributes/defaultLanguageTag")
            .and_then(Value::as_str)
            .map(str::to_string);

        self.update_session(|s| {
            s.storefront = Some(id.clone());
            s.storefront_name = name;
            if default_lang.is_some() {
                s.language = default_lang;
            }
        });
        Ok(id)
    }

    /// Ensure we hold a valid MusicKit Web Developer Token (JWT).
    pub async fn developer_token(&self, force_refresh: bool) -> Result<String> {
        let now = now_secs();
        if !force_refresh {
            {
                let s = self.session.lock();
                if let Some(tok) = s.developer_token.as_ref()
                    && s.developer_token_exp > now + DEV_TOKEN_MARGIN_SECS
                {
                    return Ok(tok.clone());
                }
            }
            let anon = self.anon_dev_token.lock();
            if let (Some(tok), exp) = (&anon.0, anon.1)
                && exp > now + DEV_TOKEN_MARGIN_SECS
            {
                return Ok(tok.clone());
            }
        }

        let (tok, exp) = self.fetch_web_developer_token().await?;
        {
            let mut anon = self.anon_dev_token.lock();
            *anon = (Some(tok.clone()), exp);
        }
        {
            let mut s = self.session.lock();
            s.developer_token = Some(tok.clone());
            s.developer_token_exp = exp;
        }
        Ok(tok)
    }

    /// Scrape Apple Music's public web app bundle for the official MusicKit Web
    /// Developer Token (`iss == "AMPWebPlay"`).
    async fn fetch_web_developer_token(&self) -> Result<(String, u64)> {
        let html = self
            .http
            .get(WEB_BROWSE_URL)
            .header("Accept", "text/html,application/xhtml+xml")
            .send()
            .await
            .context("fetch music.apple.com")?
            .error_for_status()
            .context("music.apple.com status")?
            .text()
            .await
            .context("read music.apple.com html")?;

        let scripts = extract_asset_scripts(&html);
        if scripts.is_empty() {
            bail!(t!("client.dev_token_failed").into_owned());
        }

        for script_path in scripts.into_iter().take(6) {
            let url = if script_path.starts_with("http") {
                script_path
            } else {
                format!("{WEB_ORIGIN}/{}", script_path.trim_start_matches('/'))
            };
            let Ok(resp) = self.http.get(&url).send().await else {
                continue;
            };
            let Ok(js) = resp.text().await else {
                continue;
            };
            if let Some((tok, exp)) = pick_best_musickit_jwt(&js) {
                log::debug!("applemusic: extracted web developer token (exp={exp}) from {url}");
                return Ok((tok, exp));
            }
        }

        bail!(t!("client.dev_token_failed").into_owned())
    }

    pub async fn api_get(
        &self,
        path_or_url: &str,
        query: &[(&str, String)],
        auth: bool,
    ) -> Result<Value> {
        self.api_request(Method::GET, path_or_url, query, None, auth)
            .await
    }

    pub async fn api_post(
        &self,
        path_or_url: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        auth: bool,
    ) -> Result<Value> {
        self.api_request(Method::POST, path_or_url, query, body, auth)
            .await
    }

    pub async fn api_put(
        &self,
        path_or_url: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        auth: bool,
    ) -> Result<Value> {
        self.api_request(Method::PUT, path_or_url, query, body, auth)
            .await
    }

    pub async fn api_delete(
        &self,
        path_or_url: &str,
        query: &[(&str, String)],
        auth: bool,
    ) -> Result<Value> {
        self.api_request(Method::DELETE, path_or_url, query, None, auth)
            .await
    }

    async fn api_request(
        &self,
        method: Method,
        path_or_url: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        auth: bool,
    ) -> Result<Value> {
        let user_token = if auth {
            let tok = self.session.lock().media_user_token.clone();
            if tok.trim().is_empty() {
                bail!(t!("error.login_required").into_owned());
            }
            Some(tok)
        } else {
            let tok = self.session.lock().media_user_token.clone();
            (!tok.trim().is_empty()).then_some(tok)
        };

        let mut url = if path_or_url.starts_with("http://") || path_or_url.starts_with("https://") {
            url::Url::parse(path_or_url)?
        } else {
            url::Url::parse(&format!(
                "{AMP_API_BASE}/{}",
                path_or_url.trim_start_matches('/')
            ))?
        };

        // Append extra query parameters and ensure language (`l`) is present.
        let has_lang =
            url.query_pairs().any(|(k, _)| k == "l") || query.iter().any(|(k, _)| *k == "l");
        {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query {
                pairs.append_pair(k, v);
            }
            if !has_lang {
                pairs.append_pair("l", &self.language());
            }
        }

        let mut tried_refresh = false;
        loop {
            let dev_token = self.developer_token(tried_refresh).await?;
            let mut req = self
                .http
                .request(method.clone(), url.clone())
                .header("Authorization", format!("Bearer {dev_token}"))
                .header("Origin", WEB_ORIGIN)
                .header("Referer", format!("{WEB_ORIGIN}/"))
                .header("Accept", "application/json");
            if let Some(ref mut_tok) = user_token {
                req = req.header("Media-User-Token", mut_tok);
            }
            if let Some(ref payload) = body {
                req = req.json(payload);
            }

            let resp = req.send().await.context("applemusic api request")?;
            let status = resp.status();

            if status == StatusCode::UNAUTHORIZED && !tried_refresh {
                tried_refresh = true;
                log::info!("applemusic: HTTP 401, refreshing developer token and retrying");
                continue;
            }

            if status == StatusCode::TOO_MANY_REQUESTS {
                bail!(t!("client.rate_limited").into_owned());
            }

            let text = resp.text().await.unwrap_or_default();

            if status == StatusCode::NO_CONTENT || (status.is_success() && text.trim().is_empty()) {
                return Ok(Value::Null);
            }

            if (status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN) && auth {
                // Distinguish expired user token from genuine forbidden on a specific resource:
                // 401 after refreshing dev token, or 403 on `/v1/me/*` with invalid user token.
                let lower = text.to_ascii_lowercase();
                if status == StatusCode::UNAUTHORIZED
                    || lower.contains("user token")
                    || lower.contains("invalid")
                    || path_or_url.contains("/v1/me/storefront")
                    || path_or_url.contains("/v1/me/account")
                {
                    return Err(self.health.expired(t!("client.expired").into_owned()));
                }
            }

            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if !status.is_success() {
                let code = parsed
                    .pointer("/errors/0/code")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let detail = parsed
                    .pointer("/errors/0/detail")
                    .or_else(|| parsed.pointer("/errors/0/title"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if code == "40015"
                    || detail
                        .to_ascii_lowercase()
                        .contains("subscription tier does not have access")
                {
                    log::debug!("applemusic 40015 subscription required: {detail}");
                    return Err(SubscriptionRequired.into());
                }
                if !detail.is_empty() {
                    bail!(t!("client.api_error", msg = detail).into_owned());
                }
                bail!(t!("client.http_error", status = status.as_u16()).into_owned());
            }

            return Ok(parsed);
        }
    }

    /// Paginate a standard JSON:API list (`data[]` + `next`), up to `max_items`.
    pub async fn paginate(
        &self,
        initial_path: &str,
        query: &[(&str, String)],
        auth: bool,
        max_items: usize,
    ) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        let mut first = self.api_get(initial_path, query, auth).await?;
        loop {
            if let Some(arr) = first.get("data").and_then(Value::as_array) {
                out.extend(arr.iter().cloned());
            }
            if out.len() >= max_items {
                out.truncate(max_items);
                break;
            }
            let Some(next) = first
                .get("next")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                break;
            };
            first = self.api_get(&next, &[], auth).await?;
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------- token parsing

#[derive(Debug, PartialEq, Eq)]
pub struct ExtractedTokens {
    pub media_user_token: String,
    pub developer_token: Option<String>,
}

/// Extract `media-user-token` (and optionally `Authorization: Bearer ...`) from
/// a raw token, HTTP headers, Cookie string, Cookie-Editor JSON, or cURL command.
pub fn extract_tokens(raw: &str) -> Option<ExtractedTokens> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let developer_token = extract_bearer_jwt(trimmed);

    // 1. JSON object or Cookie-Editor array.
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(v) = serde_json::from_str::<Value>(trimmed)
        && let Some(tok) = extract_from_json(&v)
    {
        return Some(ExtractedTokens {
            media_user_token: clean_token(&tok)?,
            developer_token,
        });
    }

    // 2. Explicit `media-user-token` or `music-user-token` header / cURL `-H` / cookie pair.
    if let Some(tok) = extract_named_token(trimmed) {
        return Some(ExtractedTokens {
            media_user_token: clean_token(&tok)?,
            developer_token,
        });
    }

    // 3. Fallback: try mono-core's cookie parser (handles Cookie-Editor / cURL / Cookie headers).
    let cookies = mono_core::cookies::parse_cookie_input(trimmed);
    for key in ["media-user-token", "music-user-token", "media_user_token"] {
        if let Some(v) = cookies.get(key)
            && let Some(tok) = clean_token(v)
        {
            return Some(ExtractedTokens {
                media_user_token: tok,
                developer_token,
            });
        }
    }

    // 4. Raw pasted media-user-token (single token, no spaces/newlines, >= 60 chars).
    if !trimmed.contains('\n')
        && !trimmed.contains('\r')
        && !trimmed.contains(' ')
        && !trimmed.contains(';')
        && !trimmed.starts_with("http")
        && trimmed.len() >= 60
        && let Some(tok) = clean_token(trimmed)
    {
        return Some(ExtractedTokens {
            media_user_token: tok,
            developer_token,
        });
    }

    None
}

fn extract_from_json(v: &Value) -> Option<String> {
    match v {
        Value::Object(map) => {
            for key in [
                "media-user-token",
                "music-user-token",
                "media_user_token",
                "music_user_token",
                "mediaUserToken",
                "musicUserToken",
            ] {
                if let Some(s) = map.get(key).and_then(Value::as_str)
                    && !s.trim().is_empty()
                {
                    return Some(s.to_string());
                }
            }
            if let Some(cookies) = map.get("cookies") {
                return extract_from_json(cookies);
            }
            None
        }
        Value::Array(arr) => {
            for item in arr {
                let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                if (name.eq_ignore_ascii_case("media-user-token")
                    || name.eq_ignore_ascii_case("music-user-token"))
                    && let Some(val) = item.get("value").and_then(Value::as_str)
                    && !val.trim().is_empty()
                {
                    return Some(val.to_string());
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_named_token(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    for needle in [
        "media-user-token:",
        "music-user-token:",
        "media-user-token=",
        "music-user-token=",
        "media_user_token=",
    ] {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(needle) {
            let start = search_from + rel + needle.len();
            let rest = raw[start..].trim_start();
            // Stop at quote, semicolon, newline, whitespace, or backslash.
            let end = rest
                .find(|c: char| {
                    c == '\'' || c == '"' || c == ';' || c == '\n' || c == '\r' || c.is_whitespace()
                })
                .unwrap_or(rest.len());
            let candidate = rest[..end].trim();
            if candidate.len() >= 40 {
                return Some(candidate.to_string());
            }
            search_from = start;
        }
    }
    None
}

fn extract_bearer_jwt(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let idx = lower.find("bearer ")?;
    let rest = raw[idx + "bearer ".len()..].trim_start();
    let end = rest
        .find(|c: char| c == '\'' || c == '"' || c == '\n' || c == '\r' || c.is_whitespace())
        .unwrap_or(rest.len());
    let cand = &rest[..end];
    (cand.starts_with("eyJ") && cand.split('.').count() == 3).then(|| cand.to_string())
}

fn clean_token(raw: &str) -> Option<String> {
    let mut s = raw
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_string();
    // Percent-decode common URL-encoded base64 chars from cookies (`%2B`, `%2F`, `%3D`).
    if s.contains('%') {
        s = percent_decode_basic(&s);
    }
    (s.len() >= 40).then_some(s)
}

fn percent_decode_basic(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

// ---------------------------------------------------------------- JS scraping & JWT

/// Extract `assets/index~*.js`, `assets/index-*.js`, then any other `assets/*.js` paths.
fn extract_asset_scripts(html: &str) -> Vec<String> {
    let mut priority = Vec::new();
    let mut others = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = html[pos..].find("assets/") {
        let start = pos + rel;
        let rest = &html[start..];
        let end = rest
            .find(|c: char| c == '"' || c == '\'' || c.is_whitespace() || c == '>' || c == ')')
            .unwrap_or(rest.len());
        let path = &rest[..end];
        if path.ends_with(".js") {
            let s = path.to_string();
            if path.starts_with("assets/index~") || path.starts_with("assets/index-") {
                if !priority.contains(&s) {
                    priority.push(s);
                }
            } else if !others.contains(&s) {
                others.push(s);
            }
        }
        pos = start + end.max(1);
    }
    priority.extend(others);
    priority
}

/// Scan a JS bundle for ES256 JWTs and pick the Apple Music web player token
/// (`iss == "AMPWebPlay"` preferred, otherwise the first valid unexpired MusicKit JWT).
fn pick_best_musickit_jwt(js: &str) -> Option<(String, u64)> {
    let now = now_secs();
    let mut fallback: Option<(String, u64)> = None;
    let mut pos = 0usize;
    while let Some(rel) = js[pos..].find("eyJ") {
        let start = pos + rel;
        let rest = &js[start..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
            .unwrap_or(rest.len());
        let cand = &rest[..end];
        pos = start + end.max(3);

        if cand.len() < 120 || cand.split('.').count() != 3 {
            continue;
        }
        let Some(payload) = decode_jwt_payload(cand) else {
            continue;
        };
        let exp = payload.get("exp").and_then(Value::as_u64).unwrap_or(0);
        if exp <= now {
            continue;
        }
        let iss = payload.get("iss").and_then(Value::as_str).unwrap_or("");
        if iss == "AMPWebPlay" {
            return Some((cand.to_string(), exp));
        }
        if fallback.is_none()
            && payload
                .get("root_https_origin")
                .and_then(Value::as_array)
                .is_some()
        {
            fallback = Some((cand.to_string(), exp));
        }
    }
    fallback
}

fn decode_jwt_payload(jwt: &str) -> Option<Value> {
    let payload_b64 = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn jwt_exp(jwt: &str) -> Option<u64> {
    decode_jwt_payload(jwt)?.get("exp")?.as_u64()
}

fn default_storefront() -> &'static str {
    if rust_i18n::locale().starts_with("zh") {
        "cn"
    } else {
        "us"
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_TOKEN: &str = "Atza|IwEBIGsampleMediaUserTokenValueWithEnoughLength1234567890+/==";

    #[test]
    fn extracts_raw_token() {
        let got = extract_tokens(SAMPLE_TOKEN).unwrap();
        assert_eq!(got.media_user_token, SAMPLE_TOKEN);
        assert_eq!(got.developer_token, None);
    }

    #[test]
    fn extracts_from_curl_and_bearer() {
        let jwt = "eyJ0eXAiOiJKV1QiLCJhbGciOiJFUzI1NiJ9.eyJpc3MiOiJBTVBXZWJQbGF5IiwiZXhwIjoxOTk5OTk5OTk5fQ.sig12345678901234567890";
        let curl = format!(
            "curl 'https://amp-api.music.apple.com/v1/me/storefront' \\\n  -H 'authorization: Bearer {jwt}' \\\n  -H 'media-user-token: {SAMPLE_TOKEN}'"
        );
        let got = extract_tokens(&curl).unwrap();
        assert_eq!(got.media_user_token, SAMPLE_TOKEN);
        assert_eq!(got.developer_token.as_deref(), Some(jwt));
    }

    #[test]
    fn extracts_from_cookie_encoded_and_json() {
        let encoded = "media-user-token=Atza%7CIwEBIGsampleMediaUserTokenValueWithEnoughLength1234567890%2B%2F%3D%3D; geo=CN";
        let got = extract_tokens(encoded).unwrap();
        assert_eq!(got.media_user_token, SAMPLE_TOKEN);

        let json = format!(r#"[{{"name":"media-user-token","value":"{SAMPLE_TOKEN}"}}]"#);
        let got = extract_tokens(&json).unwrap();
        assert_eq!(got.media_user_token, SAMPLE_TOKEN);
    }

    #[test]
    fn extracts_asset_scripts_prioritizing_index() {
        let html = r#"<script src="/assets/chunk-abc.js"></script><script type="module" src="/assets/index~BNq2E3hH4J.js"></script>"#;
        let scripts = extract_asset_scripts(html);
        assert_eq!(scripts[0], "assets/index~BNq2E3hH4J.js");
        assert_eq!(scripts[1], "assets/chunk-abc.js");
    }
}
