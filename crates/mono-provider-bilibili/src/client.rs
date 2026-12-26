//! HTTP plumbing: cookies, the `buvid` device cookies, WBI request signing
//! and response-code checking.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use md5::{Digest, Md5};
use mono_core::SessionHealth;
use mono_plugin::http::{Http, Request, Response};
use mono_plugin::time::{Moment, sleep};
use parking_lot::Mutex;
use rust_i18n::t;
use serde_json::Value;

pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
pub const REFERER: &str = "https://www.bilibili.com/";
pub const ORIGIN: &str = "https://www.bilibili.com";
pub const API: &str = "https://api.bilibili.com";
const ACCEPT: &str = "application/json, text/plain, */*";
const ACCEPT_LANGUAGE: &str = "zh-CN,zh;q=0.9,en;q=0.8";

/// Cookies that make up a signed-in session.
pub const SESSION_COOKIES: [&str; 5] = [
    "SESSDATA",
    "bili_jct",
    "DedeUserID",
    "DedeUserID__ckMd5",
    "sid",
];

/// Cookies worth keeping from `Set-Cookie`.
const KEPT_COOKIES: [&str; 9] = [
    "SESSDATA",
    "bili_jct",
    "DedeUserID",
    "DedeUserID__ckMd5",
    "sid",
    "buvid3",
    "buvid4",
    "b_nut",
    "bili_ticket",
];

/// Re-fetch the WBI keys after this long (Bilibili rotates them daily).
const WBI_TTL: Duration = Duration::from_secs(60 * 60);
/// Cooldown preventing concurrent callers from repeatedly refreshing keys/buvid.
const REFRESH_COOLDOWN: Duration = Duration::from_secs(2);
/// Maximum size of a subtitle JSON document we will buffer into memory.
const MAX_SUBTITLE_BYTES: usize = 4 * 1024 * 1024;

/// Backoff delays before retrying a GET rejected by transient risk control.
const RISK_RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(600), Duration::from_millis(1500)];

fn is_risk_control(code: i64) -> bool {
    matches!(code, -352 | -412 | -509 | -799)
}

const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

pub struct BilibiliApiError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for BilibiliApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::fmt::Debug for BilibiliApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BilibiliApiError")
            .field("code", &self.code)
            .field("message", &self.message)
            .finish()
    }
}

impl std::error::Error for BilibiliApiError {}

pub struct Client {
    http: Http,
    cookies: Mutex<BTreeMap<String, String>>,
    buvid_fetched_at: Mutex<Option<Moment>>,
    buvid_lock: tokio::sync::Mutex<()>,
    /// `(mixin key, fetched at)`.
    wbi: Mutex<Option<(String, Moment)>>,
    wbi_lock: tokio::sync::Mutex<()>,
    pub health: SessionHealth,
}

impl Client {
    pub fn new() -> Self {
        Self {
            http: Http::new(),
            cookies: Mutex::new(BTreeMap::new()),
            buvid_fetched_at: Mutex::new(None),
            buvid_lock: tokio::sync::Mutex::new(()),
            wbi: Mutex::new(None),
            wbi_lock: tokio::sync::Mutex::new(()),
            health: SessionHealth::default(),
        }
    }

    pub fn cookie(&self, name: &str) -> Option<String> {
        self.cookies.lock().get(name).cloned()
    }

    pub fn cookies(&self) -> BTreeMap<String, String> {
        self.cookies.lock().clone()
    }

    pub fn set_cookies(&self, map: BTreeMap<String, String>) {
        let mut cookies = self.cookies.lock();
        for (k, v) in map {
            if KEPT_COOKIES.contains(&k.as_str()) && is_valid_cookie_value(&v) {
                cookies.insert(k, v);
            }
        }
    }

    pub fn clear_session(&self) {
        let mut c = self.cookies.lock();
        for k in SESSION_COOKIES {
            c.remove(k);
        }
    }

    pub fn is_logged_in(&self) -> bool {
        self.cookies.lock().contains_key("SESSDATA")
    }

    pub fn csrf(&self) -> String {
        self.cookie("bili_jct").unwrap_or_default()
    }

    fn cookie_header(&self) -> String {
        self.cookies
            .lock()
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    pub fn absorb_cookies(&self, resp: &Response) {
        let mut changed = false;
        for s in resp.header_all("set-cookie") {
            let Some((k, v)) = s.split(';').next().and_then(|kv| kv.split_once('=')) else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            if !KEPT_COOKIES.contains(&k) {
                continue;
            }
            if v.is_empty() || v == "deleted" {
                log::debug!("bilibili cookie cleared: {k}");
                if self.cookies.lock().remove(k).is_some() {
                    changed = true;
                }
                continue;
            }
            if !is_valid_cookie_value(v) {
                log::warn!("ignoring invalid bilibili cookie value for {k}");
                continue;
            }
            log::debug!("bilibili cookie received: {k}");
            let mut cookies = self.cookies.lock();
            if cookies.get(k).map(String::as_str) != Some(v) {
                cookies.insert(k.to_string(), v.to_string());
                changed = true;
            }
        }
        if changed && self.is_logged_in() {
            self.health.mark_updated();
        }
    }

    /// The anonymous device cookies (`buvid3` / `buvid4`). Without them
    /// search and several other endpoints answer `-412`.
    async fn ensure_buvid(&self) -> Result<()> {
        if self.cookies.lock().contains_key("buvid3") {
            return Ok(());
        }
        self.refresh_buvid_from(&format!("{API}/x/frontend/finger/spi"), false)
            .await
    }

    async fn refresh_buvid(&self) -> Result<()> {
        self.refresh_buvid_from(&format!("{API}/x/frontend/finger/spi"), true)
            .await
    }

    async fn refresh_buvid_from(&self, url: &str, force: bool) -> Result<()> {
        let _guard = self.buvid_lock.lock().await;
        if !force && self.cookies.lock().contains_key("buvid3") {
            return Ok(());
        }
        if force
            && let Some(at) = *self.buvid_fetched_at.lock()
            && at.elapsed() < REFRESH_COOLDOWN
            && self.cookies.lock().contains_key("buvid3")
        {
            return Ok(());
        }
        let request = Request::get(url)
            .header("user-agent", UA)
            .header("referer", REFERER)
            .header("accept", ACCEPT)
            .header("accept-language", ACCEPT_LANGUAGE);
        let resp = self.http.send(request).await?;
        let v = self.read_json(resp)?;
        let Some(b3) = v["data"]["b_3"].as_str().filter(|s| !s.is_empty()) else {
            bail!("bilibili: missing buvid3 in finger/spi response");
        };
        let mut c = self.cookies.lock();
        if is_valid_cookie_value(b3) {
            c.insert("buvid3".into(), b3.to_string());
        } else {
            bail!("bilibili: invalid buvid3 value in finger/spi response");
        }
        if let Some(b4) = v["data"]["b_4"]
            .as_str()
            .filter(|s| is_valid_cookie_value(s))
        {
            c.insert("buvid4".into(), b4.to_string());
        }
        c.insert("b_nut".into(), (mono_core::now_ms() / 1000).to_string());
        drop(c);
        *self.buvid_fetched_at.lock() = Some(Moment::now());
        if self.is_logged_in() {
            self.health.mark_updated();
        }
        Ok(())
    }

    async fn mixin_key(&self, force: bool) -> Result<String> {
        if !force
            && let Some((key, at)) = self.wbi.lock().clone()
            && at.elapsed() < WBI_TTL
        {
            return Ok(key);
        }
        let _guard = self.wbi_lock.lock().await;
        if let Some((key, at)) = self.wbi.lock().clone()
            && ((!force && at.elapsed() < WBI_TTL) || (force && at.elapsed() < REFRESH_COOLDOWN))
        {
            return Ok(key);
        }
        // `nav` answers -101 when signed out but still carries the keys.
        let v = self
            .get_raw_retry(&format!("{API}/x/web-interface/nav"), &[])
            .await?;
        let stem = |url: &str| {
            url.rsplit('/')
                .next()
                .and_then(|f| f.split('.').next())
                .unwrap_or_default()
                .to_string()
        };
        let img = stem(v["data"]["wbi_img"]["img_url"].as_str().unwrap_or_default());
        let sub = stem(v["data"]["wbi_img"]["sub_url"].as_str().unwrap_or_default());
        if img.is_empty() || sub.is_empty() {
            bail!("bilibili: missing wbi keys");
        }
        let key = mixin_key(&format!("{img}{sub}"));
        *self.wbi.lock() = Some((key.clone(), Moment::now()));
        Ok(key)
    }

    /// GET without checking `code`.
    pub async fn get_raw(&self, url: &str, params: &[(&str, String)]) -> Result<Value> {
        self.ensure_buvid().await?;
        let query = encode_query(params);
        let full = if query.is_empty() {
            url.to_string()
        } else {
            format!("{url}?{query}")
        };
        let mut request = Request::get(full)
            .header("user-agent", UA)
            .header("referer", REFERER)
            .header("origin", ORIGIN)
            .header("accept", ACCEPT)
            .header("accept-language", ACCEPT_LANGUAGE);
        let cookie = self.cookie_header();
        if !cookie.is_empty() {
            request = request.header("cookie", cookie);
        }
        let resp = self.http.send(request).await?;
        self.read_json(resp)
    }

    pub fn read_json(&self, resp: Response) -> Result<Value> {
        self.absorb_cookies(&resp);
        ensure_http_success(&resp)?;
        let status = resp.status;
        serde_json::from_slice(&resp.body).with_context(|| {
            let text = resp.text();
            if is_html_body(&text) {
                log::warn!("bilibili returned HTML ({status}): {}", truncate(&text));
                format!("Bilibili returned HTML instead of JSON ({status})")
            } else {
                format!("Bilibili returned non-JSON ({status}): {}", truncate(&text))
            }
        })
    }

    /// GET without checking `code`, retrying transient risk control (HTTP 412/429
    /// or JSON risk-control codes).
    pub async fn get_raw_retry(&self, url: &str, params: &[(&str, String)]) -> Result<Value> {
        let mut attempts = RISK_RETRY_DELAYS.iter().enumerate();
        loop {
            match self.get_raw(url, params).await {
                Ok(v) => {
                    if let Some(code) = v["code"].as_i64().filter(|&c| is_risk_control(c)) {
                        if let Some((attempt, delay)) = attempts.next() {
                            log::info!(
                                "bilibili risk control {code} on {url}, retrying ({}/{})",
                                attempt + 1,
                                RISK_RETRY_DELAYS.len()
                            );
                            sleep(*delay).await;
                            if attempt == 0 {
                                let _ = self.refresh_buvid().await;
                            }
                            continue;
                        }
                        return Err(BilibiliApiError {
                            code,
                            message: t!("error.risk_control", code = code).into_owned(),
                        }
                        .into());
                    }
                    return Ok(v);
                }
                Err(e) => {
                    if let Some(code) = risk_control_err_code(&e)
                        && let Some((attempt, delay)) = attempts.next()
                    {
                        log::info!(
                            "bilibili risk control {code} on {url}, retrying ({}/{})",
                            attempt + 1,
                            RISK_RETRY_DELAYS.len()
                        );
                        sleep(*delay).await;
                        if attempt == 0 {
                            let _ = self.refresh_buvid().await;
                        }
                        continue;
                    }
                    return Err(e);
                }
            }
        }
    }

    /// GET and check `code`, with short backoff retries on transient risk control.
    pub async fn get(&self, url: &str, params: &[(&str, String)]) -> Result<Value> {
        let v = self.get_raw_retry(url, params).await?;
        self.check(&v, url)?;
        Ok(v)
    }

    /// [`Client::get`] owning its arguments, for futures built in closures.
    pub async fn get_owned(
        &self,
        url: String,
        params: Vec<(&'static str, String)>,
    ) -> Result<Value> {
        self.get(&url, &params).await
    }

    /// [`Client::get_wbi`] owning its arguments.
    pub async fn get_wbi_owned(
        &self,
        url: String,
        params: Vec<(&'static str, String)>,
    ) -> Result<Value> {
        self.get_wbi(&url, &params).await
    }

    /// GET with a WBI signature (`w_rid` / `wts`). Retries once with fresh
    /// keys when the signature is rejected, and backs off on transient risk control.
    pub async fn get_wbi(&self, url: &str, params: &[(&str, String)]) -> Result<Value> {
        let mut force_wbi = false;
        let mut risk_attempt = 0usize;
        loop {
            let key = self.mixin_key(force_wbi).await?;
            let signed = sign(params, &key, mono_core::now_ms() / 1000);
            let refs: Vec<(&str, String)> = signed
                .iter()
                .map(|(k, v)| (k.as_str(), v.clone()))
                .collect();
            let v = match self.get_raw(url, &refs).await {
                Ok(v) => v,
                Err(e) => {
                    if let Some(code) = risk_control_err_code(&e)
                        && risk_attempt < RISK_RETRY_DELAYS.len()
                    {
                        log::info!(
                            "bilibili risk control {code} on {url} (wbi), retrying ({}/{})",
                            risk_attempt + 1,
                            RISK_RETRY_DELAYS.len()
                        );
                        sleep(RISK_RETRY_DELAYS[risk_attempt]).await;
                        if risk_attempt == 0 {
                            let _ = self.refresh_buvid().await;
                        } else {
                            force_wbi = true;
                        }
                        risk_attempt += 1;
                        continue;
                    }
                    return Err(e);
                }
            };
            let Some(code) = v["code"].as_i64() else {
                self.check(&v, url)?;
                bail!("Bilibili API response missing integer code ({url})");
            };
            if code == -403 && !force_wbi {
                force_wbi = true;
                continue;
            }
            if is_risk_control(code) && risk_attempt < RISK_RETRY_DELAYS.len() {
                log::info!(
                    "bilibili risk control {code} on {url} (wbi), retrying ({}/{})",
                    risk_attempt + 1,
                    RISK_RETRY_DELAYS.len()
                );
                sleep(RISK_RETRY_DELAYS[risk_attempt]).await;
                if risk_attempt == 0 {
                    let _ = self.refresh_buvid().await;
                } else {
                    force_wbi = true;
                }
                risk_attempt += 1;
                continue;
            }
            self.check(&v, url)?;
            return Ok(v);
        }
    }

    /// POST a form for an account-changing call; adds the `csrf` token.
    pub async fn post(&self, url: &str, form: &[(&str, String)]) -> Result<Value> {
        self.ensure_buvid().await?;
        let csrf = self.csrf();
        if csrf.is_empty() {
            return Err(self.health.expired(t!("error.login_required").into_owned()));
        }
        let mut body: Vec<(&str, String)> = form.to_vec();
        body.push(("csrf", csrf));
        let mut request = Request::post(url, encode_query(&body))
            .header("user-agent", UA)
            .header("referer", REFERER)
            .header("origin", ORIGIN)
            .header("accept", ACCEPT)
            .header("accept-language", ACCEPT_LANGUAGE)
            .header("content-type", "application/x-www-form-urlencoded");
        let cookie = self.cookie_header();
        if !cookie.is_empty() {
            request = request.header("cookie", cookie);
        }
        let resp = self.http.send(request).await?;
        let v = self.read_json(resp)?;
        self.check(&v, url)?;
        Ok(v)
    }

    /// Fetch any JSON document (subtitle files live on a CDN without `code`).
    pub async fn get_json_plain(&self, url: &str) -> Result<Value> {
        validate_subtitle_url(url)?;
        let request = Request::get(url)
            .header("user-agent", UA)
            .header("referer", REFERER)
            .limit(MAX_SUBTITLE_BYTES);
        let resp = self.http.send(request).await?;
        ensure_http_success(&resp)?;
        let status = resp.status;
        serde_json::from_slice(&resp.body).with_context(|| {
            let text = resp.text();
            if is_html_body(&text) {
                log::warn!(
                    "bilibili subtitle returned HTML ({status}): {}",
                    truncate(&text)
                );
                format!("Bilibili subtitle returned HTML instead of JSON ({status})")
            } else {
                format!(
                    "Bilibili subtitle returned non-JSON ({status}): {}",
                    truncate(&text)
                )
            }
        })
    }

    pub fn check(&self, v: &Value, url: &str) -> Result<()> {
        let path = url.split("bilibili.com").nth(1).unwrap_or(url).to_string();
        let Some(code) = v["code"].as_i64() else {
            bail!("Bilibili API response missing integer code ({path})");
        };
        if code == 0 {
            return Ok(());
        }
        let msg = v["message"]
            .as_str()
            .or_else(|| v["msg"].as_str())
            .unwrap_or_default()
            .to_string();
        log::warn!("bilibili {path}: code {code} {msg}");
        match code {
            -101 | -111 if self.is_logged_in() => Err(self.health.expired(path)),
            -101 => Err(BilibiliApiError {
                code,
                message: t!("error.login_required").into_owned(),
            }
            .into()),
            c if is_risk_control(c) => Err(BilibiliApiError {
                code,
                message: t!("error.risk_control", code = code).into_owned(),
            }
            .into()),
            _ => Err(BilibiliApiError {
                code,
                message: t!("error.api", code = code, msg = msg, path = path).into_owned(),
            }
            .into()),
        }
    }
}

fn is_valid_cookie_value(v: &str) -> bool {
    !v.is_empty() && v != "deleted" && v.bytes().all(|b| (0x21..=0x7E).contains(&b) && b != b';')
}

fn truncate(s: &str) -> String {
    s.chars().take(200).collect()
}

fn is_html_body(s: &str) -> bool {
    let head: String = s
        .trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .chars()
        .take(16)
        .collect::<String>()
        .to_ascii_lowercase();
    head.starts_with("<!doctype") || head.starts_with("<html") || head.starts_with("<head")
}

fn risk_control_err_code(err: &anyhow::Error) -> Option<i64> {
    err.downcast_ref::<BilibiliApiError>()
        .map(|e| e.code)
        .filter(|&c| is_risk_control(c))
}

fn ensure_http_success(resp: &Response) -> Result<()> {
    if resp.ok() {
        return Ok(());
    }
    let (status, body) = (resp.status, resp.text());
    let html = is_html_body(&body);
    if status == 412 {
        log::warn!("bilibili HTTP 412: {}", truncate(&body));
        return Err(BilibiliApiError {
            code: -412,
            message: t!("error.risk_control", code = -412).into_owned(),
        }
        .into());
    }
    if status == 429 {
        let message = match (resp.header("retry-after"), html) {
            (Some(ra), true) => {
                log::warn!(
                    "bilibili HTTP 429 (retry-after: {ra}) HTML response: {}",
                    truncate(&body)
                );
                format!("Bilibili HTTP error (429, retry-after: {ra})")
            }
            (Some(ra), false) => {
                format!(
                    "Bilibili HTTP error (429, retry-after: {ra}): {}",
                    truncate(&body)
                )
            }
            (None, true) => {
                log::warn!("bilibili HTTP 429 HTML response: {}", truncate(&body));
                t!("error.risk_control", code = -509).into_owned()
            }
            (None, false) => format!("Bilibili HTTP error (429): {}", truncate(&body)),
        };
        return Err(BilibiliApiError {
            code: -509,
            message,
        }
        .into());
    }
    if html {
        log::warn!("bilibili HTTP {status} HTML response: {}", truncate(&body));
        bail!("Bilibili HTTP error ({status})");
    }
    bail!("Bilibili HTTP error ({status}): {}", truncate(&body));
}

pub(crate) fn validate_subtitle_url(raw: &str) -> Result<()> {
    let parsed = url::Url::parse(raw).context("invalid Bilibili subtitle URL")?;
    if parsed.scheme() != "https" {
        bail!("Bilibili subtitle URL must use https");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("Bilibili subtitle URL must not contain credentials");
    }
    let Some(host) = parsed.host_str() else {
        bail!("Bilibili subtitle URL missing host");
    };
    let host = host.to_ascii_lowercase();
    let allowed = host == "hdslb.com"
        || host.ends_with(".hdslb.com")
        || host == "bilibili.com"
        || host.ends_with(".bilibili.com");
    if !allowed {
        bail!("Bilibili subtitle URL host is not allowed: {host}");
    }
    Ok(())
}

/// `encodeURIComponent` for one value.
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn encode_query(params: &[(&str, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn mixin_key(raw: &str) -> String {
    let bytes = raw.as_bytes();
    MIXIN_KEY_ENC_TAB
        .iter()
        .filter_map(|&i| bytes.get(i).map(|&b| b as char))
        .take(32)
        .collect()
}

/// Sign `params` WBI-style: add `wts`, sort, strip `!'()*` from values and
/// append `w_rid = md5(query + mixin_key)`.
fn sign(params: &[(&str, String)], mixin_key: &str, wts: u64) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| {
            (
                k.to_string(),
                v.chars().filter(|c| !"!'()*".contains(*c)).collect(),
            )
        })
        .collect();
    all.push(("wts".into(), wts.to_string()));
    all.sort_by(|a, b| a.0.cmp(&b.0));
    let query = all
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&");
    let digest = Md5::digest(format!("{query}{mixin_key}").as_bytes());
    let w_rid: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    all.push(("w_rid".into(), w_rid));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wbi_signature_matches_reference() {
        // Reference values from the public WBI documentation.
        let key = mixin_key("7cd084941338484aae1ad9425b84077c4932caff0ff746eab6f01bf08b70ac45");
        assert_eq!(key, "ea1db124af3c7062474693fa704f4ff8");
        let signed = sign(
            &[
                ("foo", "114".into()),
                ("bar", "514".into()),
                ("zab", "1919810".into()),
            ],
            &key,
            1702204169,
        );
        let w_rid = &signed.iter().find(|(k, _)| k == "w_rid").unwrap().1;
        assert_eq!(w_rid, "8f6f2b5b3d485fe1886cec6a0be8c5d4");
    }

    #[test]
    fn uri_component_encoding() {
        assert_eq!(enc("a b/中"), "a%20b%2F%E4%B8%AD");
        assert_eq!(enc("A-z_0.~"), "A-z_0.~");
    }

    #[test]
    fn risk_control_codes() {
        for code in [-352, -412, -509, -799] {
            assert!(is_risk_control(code));
        }
        assert!(!is_risk_control(0));
        assert!(!is_risk_control(-101));
        assert!(!is_risk_control(-403));
    }

    #[test]
    fn check_requires_integer_code_and_returns_typed_error() {
        let c = Client::new();
        assert!(
            c.check(&serde_json::json!({}), "https://api.bilibili.com/x")
                .is_err()
        );
        assert!(
            c.check(
                &serde_json::json!({ "code": "0" }),
                "https://api.bilibili.com/x"
            )
            .is_err()
        );
        assert!(
            c.check(
                &serde_json::json!({ "code": 0 }),
                "https://api.bilibili.com/x"
            )
            .is_ok()
        );
        let err = c
            .check(
                &serde_json::json!({ "code": -412, "message": "blocked" }),
                "https://api.bilibili.com/x",
            )
            .unwrap_err();
        assert_eq!(err.downcast_ref::<BilibiliApiError>().unwrap().code, -412);
    }

    #[test]
    fn cookies_clear_and_validate() {
        let c = Client::new();
        let set = |cookie: &str| Response {
            headers: vec![("set-cookie".into(), cookie.into())],
            ..Default::default()
        };
        c.absorb_cookies(&set("SESSDATA=ok; Path=/"));
        assert!(c.is_logged_in());
        c.absorb_cookies(&set("SESSDATA=deleted; Path=/"));
        assert!(!c.is_logged_in());

        let mut empty = BTreeMap::new();
        empty.insert("SESSDATA".into(), "good".into());
        empty.insert("EVIL".into(), "bad".into());
        empty.insert("bili_jct".into(), "a\r\nb".into());
        empty.insert("DedeUserID".into(), "1;2".into());
        c.set_cookies(empty);
        assert_eq!(c.cookie("SESSDATA").as_deref(), Some("good"));
        assert!(c.cookie("EVIL").is_none());
        assert!(c.cookie("bili_jct").is_none());
        assert!(c.cookie("DedeUserID").is_none());
    }

    #[test]
    fn subtitle_url_validation() {
        assert!(validate_subtitle_url("https://aisubtitle.hdslb.com/bfs/sub.json").is_ok());
        assert!(validate_subtitle_url("https://i0.hdslb.com/sub.json").is_ok());
        assert!(validate_subtitle_url("https://api.bilibili.com/sub.json").is_ok());
        for bad in [
            "http://aisubtitle.hdslb.com/sub.json",
            "https://127.0.0.1/sub.json",
            "https://evil.com/sub.json",
            "https://hdslb.com.evil.com/sub.json",
            "https://user:pass@aisubtitle.hdslb.com/sub.json",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_subtitle_url(bad).is_err(),
                "expected err for {bad}"
            );
        }
    }

    #[tokio::test]
    async fn read_json_and_buvid_singleflight_and_missing_b3() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let hits_srv = hits_srv.clone();
                tokio::spawn(async move {
                    let mut req = [0u8; 1024];
                    let _ = sock.read(&mut req).await;
                    hits_srv.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    let body = br#"{"code":0,"data":{"b_3":"B3_TEST","b_4":"B4_TEST"}}"#;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                });
            }
        });

        let c = Arc::new(Client::new());
        let url = format!("http://{addr}/spi");
        let mut tasks = Vec::new();
        for _ in 0..4 {
            let c = c.clone();
            let u = url.clone();
            tasks.push(tokio::spawn(async move {
                c.refresh_buvid_from(&u, false).await
            }));
        }
        for t in tasks {
            t.await.unwrap().unwrap();
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(c.cookie("buvid3").as_deref(), Some("B3_TEST"));

        // Missing b_3 must fail rather than returning Ok(()) without buvid3.
        let bad_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bad_addr = bad_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = bad_listener.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req).await;
            let body = br#"{"code":0,"data":{}}"#;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(body).await;
        });
        let c2 = Client::new();
        assert!(
            c2.refresh_buvid_from(&format!("http://{bad_addr}/spi"), false)
                .await
                .is_err()
        );
        assert!(c2.cookie("buvid3").is_none());

        // Oversized body must fail.
        let big_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let big_addr = big_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = big_listener.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req).await;
            let body = vec![b'x'; 1024];
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&body).await;
        });
        let request = Request::get(format!("http://{big_addr}/big")).limit(128);
        assert!(c.http.send(request).await.is_err());

        // Non-2xx JSON body must fail.
        let err_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let err_addr = err_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = err_listener.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req).await;
            let body = br#"{"code":0}"#;
            let head = format!(
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 3\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(body).await;
        });
        let request = Request::get(format!("http://{err_addr}/429"));
        let resp = c.http.send(request).await.unwrap();
        let err = c.read_json(resp).unwrap_err().to_string();
        assert!(err.contains("429") && err.contains("retry-after: 3"));
    }

    fn seeded_offline_client() -> Client {
        let c = Client::new();
        let mut cookies = BTreeMap::new();
        cookies.insert("buvid3".into(), "B3_SEED".into());
        c.set_cookies(cookies);
        *c.buvid_fetched_at.lock() = Some(Moment::now());
        c
    }

    #[tokio::test]
    async fn http_412_html_retries_and_recovers() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let hits_srv = hits_srv.clone();
                tokio::spawn(async move {
                    let mut req = [0u8; 1024];
                    let _ = sock.read(&mut req).await;
                    let n = hits_srv.fetch_add(1, Ordering::SeqCst);
                    let (status, body) = if n == 0 {
                        (
                            "412 Precondition Failed",
                            br#"<!DOCTYPE html><html lang="zh-cn"><head><meta http-equiv="Access-Control-Allow-Origin" content="*" /></head></html>"#.as_slice(),
                        )
                    } else {
                        ("200 OK", br#"{"code":0,"data":{"ok":true}}"#.as_slice())
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                });
            }
        });

        let c = seeded_offline_client();
        let v = c.get(&format!("http://{addr}/test"), &[]).await.unwrap();
        assert_eq!(v["data"]["ok"], true);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn http_412_html_exhausted_returns_localized_error_without_html() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut req = [0u8; 1024];
                    let _ = sock.read(&mut req).await;
                    let body = br#"<!DOCTYPE html><html lang="zh-cn"><head><meta http-equiv="Access-Control-Allow-Origin" content="*" /></head></html>"#;
                    let head = format!(
                        "HTTP/1.1 412 Precondition Failed\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                });
            }
        });

        let c = seeded_offline_client();
        let err = c
            .get(&format!("http://{addr}/blocked"), &[])
            .await
            .unwrap_err();
        assert_eq!(err.downcast_ref::<BilibiliApiError>().unwrap().code, -412);
        let msg = err.to_string();
        assert!(!msg.contains("<!DOCTYPE") && !msg.contains("<html") && !msg.contains("<meta"));
    }

    #[tokio::test]
    async fn http_502_html_strips_markup() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req).await;
            let body = b"<html><head><title>502 Bad Gateway</title></head><body>oops</body></html>";
            let head = format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(body).await;
        });

        let c = seeded_offline_client();
        let err = c
            .get(&format!("http://{addr}/502"), &[])
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("502"));
        assert!(!err.contains("<html") && !err.contains("<head"));
    }

    #[tokio::test]
    async fn refresh_buvid_marks_session_updated_when_logged_in() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut req = [0u8; 1024];
                    let _ = sock.read(&mut req).await;
                    let body = br#"{"code":0,"data":{"b_3":"B3_NEW","b_4":"B4_NEW"}}"#;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                });
            }
        });

        let url = format!("http://{addr}/spi");

        let logged_out = Client::new();
        logged_out.refresh_buvid_from(&url, true).await.unwrap();
        assert!(!logged_out.health.take_updated());

        let logged_in = Client::new();
        let mut cookies = BTreeMap::new();
        cookies.insert("SESSDATA".into(), "sess".into());
        logged_in.set_cookies(cookies);
        logged_in.refresh_buvid_from(&url, true).await.unwrap();
        assert!(logged_in.health.take_updated());
    }
}
