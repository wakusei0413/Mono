//! InnerTube HTTP transport for YouTube Music (`WEB_REMIX`) and YouTube (`WEB`).

use anyhow::{Context as _, Result, anyhow, bail};
use mono_plugin::http::{Http, Request, Response};
use parking_lot::Mutex;
use rust_i18n::t;
use serde_json::{Value, json};

use crate::auth::{YTM_ORIGIN, YtmSession};

pub const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub const WEB_REMIX_VERSION: &str = "1.20250101.01.00";
pub const WEB_YT_VERSION: &str = "2.20250101.00.00";
pub const YT_ORIGIN: &str = "https://www.youtube.com";
pub fn proxy_hint() -> String {
    t!("error.proxy_hint").into_owned()
}

/// Wrap network transport errors with an actionable proxy hint for mainland China users.
pub fn wrap_net_err(err: anyhow::Error) -> anyhow::Error {
    anyhow!("{} ({err:#})", proxy_hint())
}

pub struct InnerTube {
    pub http: Http,
    pub session: Mutex<YtmSession>,
    pub visitor_data: Mutex<Option<String>>,
    /// Dedicated unauthenticated `visitorData` for anonymous player clients
    /// (`VISIONOS` / `ANDROID_VR` / `IOS`), kept separate from web cookies.
    pub anon_visitor_data: Mutex<Option<String>>,
    pub health: mono_core::SessionHealth,
}

impl InnerTube {
    pub fn new() -> Self {
        Self {
            http: Http::new(),
            session: Mutex::new(YtmSession::default()),
            visitor_data: Mutex::new(None),
            anon_visitor_data: Mutex::new(None),
            health: mono_core::SessionHealth::default(),
        }
    }

    /// Fetch (and cache) a fresh anonymous `visitorData` token from YouTube's
    /// `visitor_id` endpoint for unauthenticated stream resolution.
    pub async fn anonymous_visitor_data(&self, force_refresh: bool) -> Option<String> {
        if !force_refresh && let Some(vd) = self.anon_visitor_data.lock().clone() {
            return Some(vd);
        }
        let body = json!({
            "context": {
                "client": {
                    "clientName": "VISIONOS",
                    "clientVersion": "0.1",
                    "hl": "zh-CN",
                }
            }
        });
        let request = Request::json(
            "https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false",
            &body,
        )
        .header("user-agent", WEB_UA);
        let resp = self.http.send(request).await.ok()?;
        let v: Value = resp.json().ok()?;
        let vd = v["responseContext"]["visitorData"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)?;
        *self.anon_visitor_data.lock() = Some(vd.clone());
        Some(vd)
    }

    pub fn is_logged_in(&self) -> bool {
        self.session.lock().is_valid()
    }

    pub fn current_visitor_data(&self) -> Option<String> {
        self.visitor_data
            .lock()
            .clone()
            .or_else(|| self.session.lock().visitor_data.clone())
    }

    pub fn absorb_visitor_data(&self, v: &Value) {
        if let Some(vd) = v["responseContext"]["visitorData"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            *self.visitor_data.lock() = Some(vd.to_string());
        }
    }

    fn web_remix_context(&self) -> Value {
        let mut client = json!({
            "clientName": "WEB_REMIX",
            "clientVersion": WEB_REMIX_VERSION,
            "hl": "zh-CN",
            "userAgent": WEB_UA,
        });
        if let Some(vd) = self.current_visitor_data()
            && let Value::Object(map) = &mut client
        {
            map.insert("visitorData".into(), Value::String(vd));
        }
        json!({ "client": client })
    }

    fn web_yt_context(&self) -> Value {
        let mut client = json!({
            "clientName": "WEB",
            "clientVersion": WEB_YT_VERSION,
            "hl": "zh-CN",
            "userAgent": WEB_UA,
        });
        if let Some(vd) = self.current_visitor_data()
            && let Value::Object(map) = &mut client
        {
            map.insert("visitorData".into(), Value::String(vd));
        }
        json!({ "client": client })
    }

    /// Call `https://music.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false`
    /// as the `WEB_REMIX` client (attaching browser Cookie + SAPISIDHASH when signed in).
    pub async fn web_remix(&self, endpoint: &str, mut body: Value) -> Result<Value> {
        if let Value::Object(map) = &mut body {
            map.insert("context".into(), self.web_remix_context());
        }
        let url = format!("https://music.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false");
        let session = self.session.lock().clone();
        let vd = self.current_visitor_data();

        let mut req = Request::json(url, &body)
            .header("user-agent", WEB_UA)
            .header("origin", YTM_ORIGIN)
            .header("referer", "https://music.youtube.com/")
            .header("accept-language", "zh-CN,zh;q=0.9,en;q=0.8")
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", WEB_REMIX_VERSION);

        if let Some(vd) = vd {
            req = req.header("X-Goog-Visitor-Id", vd);
        }
        if session.is_valid() {
            req = req
                .header("cookie", &session.cookie)
                .header("X-Origin", YTM_ORIGIN)
                .header("X-Goog-AuthUser", &session.auth_user)
                .header("X-Youtube-Bootstrap-Logged-In", "true");
            if let Some(auth) = session.authorization_header(YTM_ORIGIN) {
                req = req.header("authorization", auth);
            }
        }

        let resp = self.http.send(req).await.map_err(wrap_net_err)?;
        self.read_json(resp, endpoint)
    }

    /// Call `https://www.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false`
    /// as the standard `WEB` client (used for video comments). Signed in, the
    /// browser cookies are sent too (they are `.youtube.com` cookies), so
    /// comment like / reply actions come back and can be performed.
    pub async fn web_youtube(&self, endpoint: &str, mut body: Value) -> Result<Value> {
        if let Value::Object(map) = &mut body {
            map.insert("context".into(), self.web_yt_context());
        }
        let url = format!("https://www.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false");
        let vd = self.current_visitor_data();

        let mut req = Request::json(url, &body)
            .header("user-agent", WEB_UA)
            .header("origin", "https://www.youtube.com")
            .header("referer", "https://www.youtube.com/")
            .header("accept-language", "zh-CN,zh;q=0.9,en;q=0.8")
            .header("X-YouTube-Client-Name", "1")
            .header("X-YouTube-Client-Version", WEB_YT_VERSION);

        if let Some(vd) = vd {
            req = req.header("X-Goog-Visitor-Id", vd);
        }
        let session = self.session.lock().clone();
        if session.is_valid() {
            req = req
                .header("cookie", &session.cookie)
                .header("X-Origin", YT_ORIGIN)
                .header("X-Goog-AuthUser", &session.auth_user)
                .header("X-Youtube-Bootstrap-Logged-In", "true");
            if let Some(auth) = session.authorization_header(YT_ORIGIN) {
                req = req.header("authorization", auth);
            }
        }

        let resp = self.http.send(req).await.map_err(wrap_net_err)?;
        self.read_json(resp, endpoint)
    }

    fn read_json(&self, resp: Response, endpoint: &str) -> Result<Value> {
        let status = resp.status;
        let text = resp.text();
        let v: Value = serde_json::from_str(&text).with_context(|| {
            t!(
                "error.non_json",
                status = status,
                endpoint = endpoint,
                body = truncate(&text)
            )
            .into_owned()
        })?;
        self.absorb_visitor_data(&v);
        if let Some(err) = v.get("error") {
            let code = err["code"].as_i64().unwrap_or(i64::from(status));
            let msg = err["message"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| t!("error.unknown").into_owned());
            if code == 401 || code == 403 {
                let msg = t!("error.auth_failed", code = code).into_owned();
                if self.is_logged_in() {
                    return Err(self.health.expired(msg));
                }
                bail!(msg);
            }
            bail!(t!("error.api", code = code, msg = msg, endpoint = endpoint).into_owned());
        }
        if !resp.ok() {
            bail!(t!("error.http", status = status, endpoint = endpoint).into_owned());
        }
        Ok(v)
    }
}

pub fn truncate(s: &str) -> String {
    s.chars().take(200).collect()
}
