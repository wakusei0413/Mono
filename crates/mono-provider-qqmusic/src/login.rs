//! QQ Music QR login (QQ QR + WeChat QR) and session credential storage.

use rust_i18n::t;
use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use mono_core::{LoginChallenge, LoginStatus, QrImage};
use reqwest::header;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{QqMusicProvider, WEB_UA, sign};

const QQ_APPID: &str = "716027609";
const QQ_3RD_AID: &str = "100497308";
const WX_APPID: &str = "wx48db31d50e334801";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QqSession {
    pub musicid: u64,
    pub str_musicid: String,
    pub musickey: String,
    pub refresh_key: String,
    pub refresh_token: String,
    pub openid: String,
    pub unionid: String,
    pub encrypt_uin: String,
    /// `2` = QQ login, `1` = WeChat login.
    pub login_type: u8,
    pub nickname: String,
    pub avatar_url: Option<String>,
    pub musickey_created_at: i64,
    pub key_expires_in: i64,
}

impl QqSession {
    pub fn is_valid(&self) -> bool {
        !self.musickey.is_empty() && (self.musicid > 0 || !self.str_musicid.is_empty())
    }

    pub fn uin_str(&self) -> String {
        if !self.str_musicid.is_empty() {
            self.str_musicid.clone()
        } else {
            self.musicid.to_string()
        }
    }

    pub fn cookie_header(&self) -> String {
        if !self.is_valid() {
            return String::new();
        }
        let uin = self.uin_str();
        let mut parts = vec![
            format!("uin={uin}"),
            format!("qqmusic_uin={uin}"),
            format!("qm_keyst={}", self.musickey),
            format!("qqmusic_key={}", self.musickey),
            format!("tmeLoginType={}", self.login_type),
        ];
        if !self.encrypt_uin.is_empty() {
            parts.push(format!("euin={}", self.encrypt_uin));
        }
        if !self.openid.is_empty() {
            parts.push(format!("openid={}", self.openid));
        }
        parts.join("; ")
    }
}

pub enum PendingQr {
    Qq { qrsig: String },
    WeChat { uuid: String },
}

impl QqMusicProvider {
    pub(crate) async fn create_qq_qr(&self) -> Result<LoginChallenge> {
        let t: f64 = rand::random();
        let url = format!(
            "https://ssl.ptlogin2.qq.com/ptqrshow?appid={QQ_APPID}&e=2&l=M&s=3&d=72&v=4&t={t}&daid=383&pt_3rd_aid={QQ_3RD_AID}"
        );
        let resp = self
            .http
            .get(&url)
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://xui.ptlogin2.qq.com/")
            .send()
            .await?;
        let mut qrsig = None;
        for val in resp.headers().get_all(header::SET_COOKIE) {
            if let Ok(s) = val.to_str()
                && let Some(first) = s.split(';').next()
                && let Some((k, v)) = first.split_once('=')
                && k.trim() == "qrsig"
            {
                qrsig = Some(v.trim().to_string());
            }
        }
        let qrsig = qrsig.ok_or_else(|| anyhow!(t!("login.qrsig_missing").into_owned()))?;
        let png = resp.bytes().await?.to_vec();
        if png.is_empty() {
            bail!(t!("login.qr_empty").into_owned());
        }
        let key = format!("qq:{}", rand::random::<u64>());
        self.pending_qr
            .lock()
            .insert(key.clone(), PendingQr::Qq { qrsig });
        Ok(LoginChallenge::Qr {
            key,
            image: QrImage::Image(png),
        })
    }

    pub(crate) async fn create_wechat_qr(&self) -> Result<LoginChallenge> {
        let page_url = format!(
            "https://open.weixin.qq.com/connect/qrconnect?appid={WX_APPID}&redirect_uri=https%3A%2F%2Fy.qq.com%2Fportal%2Fwx_redirect.html%3Flogin_type%3D2%26surl%3Dhttps%3A%2F%2Fy.qq.com%2F&response_type=code&scope=snsapi_login&state=STATE&href=https%3A%2F%2Fy.qq.com%2Fmediastyle%2Fmusic_v17%2Fsrc%2Fcss%2Fpopup_wechat.css"
        );
        let html = self
            .http
            .get(&page_url)
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://y.qq.com/")
            .send()
            .await?
            .text()
            .await?;
        let uuid = extract_wx_uuid(&html)
            .ok_or_else(|| anyhow!(t!("login.wx_uuid_missing").into_owned()))?;
        let qr_url = format!("https://open.weixin.qq.com/connect/qrcode/{uuid}");
        let png = self
            .http
            .get(&qr_url)
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://open.weixin.qq.com/")
            .send()
            .await?
            .bytes()
            .await?
            .to_vec();
        if png.is_empty() {
            bail!(t!("login.wx_qr_empty").into_owned());
        }
        let key = format!("wx:{}", rand::random::<u64>());
        self.pending_qr
            .lock()
            .insert(key.clone(), PendingQr::WeChat { uuid });
        Ok(LoginChallenge::Qr {
            key,
            image: QrImage::Image(png),
        })
    }

    pub(crate) async fn check_qr(&self, key: &str) -> Result<LoginStatus> {
        let pending = {
            let guard = self.pending_qr.lock();
            match guard.get(key) {
                Some(PendingQr::Qq { qrsig }) => Some((true, qrsig.clone())),
                Some(PendingQr::WeChat { uuid }) => Some((false, uuid.clone())),
                None => None,
            }
        };
        let Some((is_qq, token)) = pending else {
            return Ok(LoginStatus::Expired);
        };
        if is_qq {
            self.check_qq_qr(key, &token).await
        } else {
            self.check_wechat_qr(key, &token).await
        }
    }

    async fn check_qq_qr(&self, key: &str, qrsig: &str) -> Result<LoginStatus> {
        let ptqrtoken = sign::hash33(qrsig);
        let ts = chrono::Utc::now().timestamp_millis();
        let url = format!(
            "https://ssl.ptlogin2.qq.com/ptqrlogin?u1=https%3A%2F%2Fgraph.qq.com%2Foauth2.0%2Flogin_jump&ptqrtoken={ptqrtoken}&ptredirect=0&h=1&t=1&g=1&from_ui=1&ptlang=2052&action=0-0-{ts}&js_ver=20102616&js_type=1&pt_uistyle=40&aid={QQ_APPID}&daid=383&pt_3rd_aid={QQ_3RD_AID}&has_onekey=1"
        );
        let text = self
            .http
            .get(&url)
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://xui.ptlogin2.qq.com/")
            .header(header::COOKIE, format!("qrsig={qrsig}"))
            .send()
            .await?
            .text()
            .await?;

        let parts = parse_ptui_cb(&text);
        let code = parts.first().map(String::as_str).unwrap_or("");
        match code {
            "66" => Ok(LoginStatus::Waiting),
            "67" => Ok(LoginStatus::Scanned {
                nickname: parts.get(5).filter(|s| !s.is_empty()).cloned(),
            }),
            "65" => {
                self.pending_qr.lock().remove(key);
                Ok(LoginStatus::Expired)
            }
            "0" => {
                let jump_url = parts
                    .get(2)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!(t!("login.qq_redirect_missing").into_owned()))?
                    .clone();
                let nickname = parts.get(5).cloned().unwrap_or_default();
                self.pending_qr.lock().remove(key);
                match self.finish_qq_oauth(&jump_url, &nickname).await {
                    Ok(()) => Ok(LoginStatus::Confirmed),
                    Err(e) => Ok(LoginStatus::Failed(e.to_string())),
                }
            }
            other => {
                let msg = parts.get(4).cloned().unwrap_or_default();
                Ok(LoginStatus::Failed(
                    t!("login.qq_status", other = other, msg = msg).into_owned(),
                ))
            }
        }
    }

    async fn finish_qq_oauth(&self, jump_url: &str, nickname: &str) -> Result<()> {
        let no_redir = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(20))
            .build()?;

        // Step 1: visit check_sig jump_url to collect p_skey / skey / uin cookies.
        let mut cookies = BTreeMap::new();
        let resp = no_redir
            .get(jump_url)
            .header(header::USER_AGENT, WEB_UA)
            .send()
            .await?;
        collect_set_cookies(resp.headers(), &mut cookies);

        let p_skey = cookies
            .get("p_skey")
            .or_else(|| cookies.get("skey"))
            .cloned()
            .ok_or_else(|| anyhow!(t!("login.p_skey_missing").into_owned()))?;
        let gtk = sign::g_tk(&p_skey);
        let cookie_hdr: String = cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");

        // Step 2: authorize OAuth2 to obtain `code` from `Location`.
        let ts = chrono::Utc::now().timestamp();
        let form = [
            ("response_type", "code".to_string()),
            ("client_id", QQ_3RD_AID.to_string()),
            (
                "redirect_uri",
                "https://y.qq.com/portal/wx_redirect.html?login_type=1&surl=https://y.qq.com/"
                    .to_string(),
            ),
            ("scope", "get_user_info".to_string()),
            ("state", "state".to_string()),
            ("switch", String::new()),
            ("from_ptlogin", "1".to_string()),
            ("src", "1".to_string()),
            ("update_auth", "1".to_string()),
            ("openapi", "1010_1030".to_string()),
            ("g_tk", gtk.to_string()),
            ("auth_time", ts.to_string()),
            ("ui", format!("{:032x}", rand::random::<u128>())),
        ];
        let auth_resp = no_redir
            .post("https://graph.qq.com/oauth2.0/authorize")
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://graph.qq.com/oauth2.0/show")
            .header(header::COOKIE, cookie_hdr)
            .form(&form)
            .send()
            .await?;
        let location = auth_resp
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| anyhow!(t!("login.oauth_no_code_redirect").into_owned()))?;
        let code = extract_query_param(location, "code")
            .ok_or_else(|| anyhow!(t!("login.oauth_no_code").into_owned()))?;

        // Step 3: exchange code for QQ Music musickey / musicid.
        self.exchange_oauth_code(&code, 2, QQ_3RD_AID, nickname)
            .await
    }

    async fn check_wechat_qr(&self, key: &str, uuid: &str) -> Result<LoginStatus> {
        let ts = chrono::Utc::now().timestamp_millis();
        let url = format!("https://lp.open.weixin.qq.com/connect/l/qrconnect?uuid={uuid}&_={ts}");
        // WeChat long-polls for ~25s when idle; keep timeout short so UI stays responsive.
        let resp = self
            .http
            .get(&url)
            .timeout(std::time::Duration::from_secs(6))
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://open.weixin.qq.com/")
            .send()
            .await;
        let text = match resp {
            Ok(r) => r.text().await.unwrap_or_default(),
            Err(e) if e.is_timeout() => return Ok(LoginStatus::Waiting),
            Err(e) => return Ok(LoginStatus::Failed(e.to_string())),
        };
        let errcode = parse_wx_errcode(&text).unwrap_or(408);
        match errcode {
            408 => Ok(LoginStatus::Waiting),
            404 => Ok(LoginStatus::Scanned { nickname: None }),
            402 | 403 => {
                self.pending_qr.lock().remove(key);
                Ok(LoginStatus::Expired)
            }
            405 => {
                self.pending_qr.lock().remove(key);
                let code = parse_wx_code(&text)
                    .ok_or_else(|| anyhow!(t!("login.wx_no_code").into_owned()))?;
                match self.exchange_oauth_code(&code, 1, WX_APPID, "").await {
                    Ok(()) => Ok(LoginStatus::Confirmed),
                    Err(e) => Ok(LoginStatus::Failed(e.to_string())),
                }
            }
            other => Ok(LoginStatus::Failed(
                t!("login.wx_status", other = other).into_owned(),
            )),
        }
    }

    async fn exchange_oauth_code(
        &self,
        code: &str,
        login_mode: u8,
        appid: &str,
        fallback_nick: &str,
    ) -> Result<()> {
        let v = if login_mode == 2 {
            // QQ Connect login uses `QQConnectLogin.LoginServer.QQLogin`.
            self.musicu_with_comm(
                json!({
                    "g_tk": 5381,
                    "platform": "yqq",
                    "ct": 24,
                    "cv": 0,
                    "tmeLoginType": 2,
                }),
                "QQConnectLogin.LoginServer",
                "QQLogin",
                json!({
                    "code": code,
                }),
            )
            .await?
        } else {
            // WeChat login uses `music.login.LoginServer.Login` with `tmeLoginType: 1` in `comm`.
            self.musicu_with_comm(
                json!({
                    "tmeAppID": "qqmusic",
                    "tmeLoginType": 1,
                    "ct": 11,
                    "cv": 13020508,
                }),
                "music.login.LoginServer",
                "Login",
                json!({
                    "code": code,
                    "strAppid": appid,
                }),
            )
            .await?
        };
        *self.session.lock() = session_from_login(&v, login_mode, fallback_nick)?;
        Ok(())
    }

    /// Comm block of the QQ Music app's phone sign-in.
    fn phone_comm() -> serde_json::Value {
        json!({
            "tmeAppID": "qqmusic",
            "tmeLoginMethod": "3",
            "tmeLoginType": "0",
            "ct": "11",
            "cv": "13020508",
            "v": "13020508",
            "format": "json",
            "inCharset": "utf-8",
            "outCharset": "utf-8",
        })
    }

    pub(crate) async fn send_sms_code(&self, phone: &str, country_code: &str) -> Result<()> {
        let req0 = self
            .musicu_unchecked(
                Self::phone_comm(),
                "music.login.LoginServer",
                "SendPhoneAuthCode",
                json!({
                    "tmeAppid": "qqmusic",
                    "phoneNo": phone,
                    "areaCode": country_code,
                }),
            )
            .await?;
        let code = req0["code"].as_i64().unwrap_or(-1);
        log::info!("qqmusic: sms code sent, code {code}");
        match code {
            0 => Ok(()),
            20276 | 104400 => bail!(t!("login.bad_phone").into_owned()),
            100001 => bail!(t!("login.too_frequent").into_owned()),
            20271 => bail!(t!("login.needs_captcha").into_owned()),
            c => {
                log::warn!("qqmusic: SendPhoneAuthCode: {req0}");
                bail!(t!("login.sms_failed", code = c).into_owned())
            }
        }
    }

    pub(crate) async fn sms_login(
        &self,
        phone: &str,
        code: &str,
        country_code: &str,
    ) -> Result<()> {
        let req0 = self
            .musicu_unchecked(
                Self::phone_comm(),
                "music.login.LoginServer",
                "Login",
                json!({
                    "code": code,
                    "phoneNo": phone,
                    "areaCode": country_code,
                    "loginMode": 1,
                }),
            )
            .await?;
        match req0["code"].as_i64().unwrap_or(-1) {
            0 => {}
            20271 | 20274 => bail!(t!("login.wrong_code").into_owned()),
            c => {
                log::warn!("qqmusic: phone Login: {req0}");
                bail!(t!("login.sms_login_failed", code = c).into_owned())
            }
        }
        let login_type = req0["data"]["loginType"]
            .as_u64()
            .and_then(|t| u8::try_from(t).ok())
            .unwrap_or(0);
        *self.session.lock() = session_from_login(&req0, login_type, "")?;
        Ok(())
    }

    /// Refresh `musickey` using stored `refresh_key` if nearing expiry.
    /// Fails with `SessionExpired` once the key is past its lifetime and
    /// can't be renewed.
    pub(crate) async fn refresh_if_needed(&self) -> anyhow::Result<()> {
        let s = self.session.lock().clone();
        if !s.is_valid() {
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp();
        let expires_at = s.musickey_created_at + s.key_expires_in;
        if s.musickey_created_at > 0 && expires_at - now > 12 * 3600 {
            return Ok(());
        }
        let past_due = s.musickey_created_at > 0 && expires_at <= now;
        if s.refresh_key.is_empty() {
            return if past_due {
                Err(self.health.expired("musickey"))
            } else {
                Ok(())
            };
        }
        log::info!("qqmusic: refreshing musickey");
        let res = self
            .musicu_with_comm(
                json!({
                    "tmeAppID": "qqmusic",
                    "tmeLoginType": s.login_type,
                    "ct": 11,
                    "cv": 13020508,
                }),
                "music.login.LoginServer",
                "Login",
                json!({
                    "refresh_key": s.refresh_key,
                    "refresh_token": s.refresh_token,
                    "musickey": s.musickey,
                    "musicid": s.musicid,
                    "openid": s.openid,
                }),
            )
            .await;
        match res {
            Ok(v) => {
                let Some(new_key) = v["data"]["musickey"].as_str().filter(|k| !k.is_empty()) else {
                    log::warn!("qqmusic: refresh returned no musickey");
                    return if past_due {
                        Err(self.health.expired("refresh"))
                    } else {
                        Ok(())
                    };
                };
                let mut cur = self.session.lock();
                cur.musickey = new_key.to_string();
                if let Some(rk) = v["data"]["refresh_key"].as_str().filter(|k| !k.is_empty()) {
                    cur.refresh_key = rk.to_string();
                }
                cur.musickey_created_at = v["data"]["musickeyCreateTime"].as_i64().unwrap_or(now);
                cur.key_expires_in = v["data"]["keyExpiresIn"].as_i64().unwrap_or(259_200);
                drop(cur);
                self.health.reset();
                log::info!("qqmusic: musickey refreshed");
                Ok(())
            }
            Err(e) if mono_core::is_session_expired(&e) => Err(e),
            Err(e) if past_due => {
                log::warn!("qqmusic: refresh failed past expiry: {e}");
                Err(self.health.expired("refresh"))
            }
            // Network hiccup while the key is still valid: try again later.
            Err(e) => {
                log::warn!("qqmusic: refresh failed: {e}");
                Ok(())
            }
        }
    }
}

/// The session a `music.login.LoginServer` / QQ Connect response carries.
fn session_from_login(
    v: &serde_json::Value,
    login_type: u8,
    fallback_nick: &str,
) -> Result<QqSession> {
    let data = &v["data"];
    let musickey = data["musickey"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!(t!("login.musickey_missing", v = v).into_owned()))?
        .to_string();
    let musicid = data["musicid"]
        .as_u64()
        .or_else(|| data["str_musicid"].as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0);
    let str_musicid = data["str_musicid"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| musicid.to_string());
    Ok(QqSession {
        musicid,
        str_musicid,
        musickey,
        refresh_key: data["refresh_key"].as_str().unwrap_or("").to_string(),
        refresh_token: data["refresh_token"].as_str().unwrap_or("").to_string(),
        openid: data["openid"].as_str().unwrap_or("").to_string(),
        unionid: data["unionid"].as_str().unwrap_or("").to_string(),
        encrypt_uin: data["encryptUin"].as_str().unwrap_or("").to_string(),
        login_type,
        nickname: data["nick"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_nick)
            .to_string(),
        avatar_url: crate::parse::https_url(&data["logo"])
            .or_else(|| crate::parse::https_url(&data["headimgurl"])),
        musickey_created_at: data["musickeyCreateTime"]
            .as_i64()
            .unwrap_or_else(|| chrono::Utc::now().timestamp()),
        key_expires_in: data["keyExpiresIn"].as_i64().unwrap_or(259_200),
    })
}

fn collect_set_cookies(headers: &header::HeaderMap, out: &mut BTreeMap<String, String>) {
    for val in headers.get_all(header::SET_COOKIE) {
        if let Ok(s) = val.to_str()
            && let Some(first) = s.split(';').next()
            && let Some((k, v)) = first.split_once('=')
        {
            let (k, v) = (k.trim(), v.trim());
            if !k.is_empty() && !v.is_empty() {
                out.insert(k.to_string(), v.to_string());
            }
        }
    }
}

fn extract_query_param(url_str: &str, name: &str) -> Option<String> {
    let parsed = url::Url::parse(url_str).ok()?;
    parsed
        .query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

fn parse_ptui_cb(body: &str) -> Vec<String> {
    let Some(start) = body.find("ptuiCB(") else {
        return Vec::new();
    };
    let rest = &body[start + 7..];
    let Some(end) = rest.rfind(')') else {
        return Vec::new();
    };
    let inner = &rest[..end];
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    for ch in inner.chars() {
        match ch {
            '\'' => in_quote = !in_quote,
            ',' if !in_quote => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ if in_quote => cur.push(ch),
            _ => {}
        }
    }
    out.push(cur.trim().to_string());
    out
}

fn extract_wx_uuid(html: &str) -> Option<String> {
    let marker = "/connect/qrcode/";
    let idx = html.find(marker)?;
    let rest = &html[idx + marker.len()..];
    let end = rest.find(['"', '\'', '<', ' ', '?'])?;
    let uuid = rest[..end].trim();
    (!uuid.is_empty()).then(|| uuid.to_string())
}

fn parse_wx_errcode(body: &str) -> Option<i64> {
    let marker = "wx_errcode=";
    let idx = body.find(marker)?;
    let rest = &body[idx + marker.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn parse_wx_code(body: &str) -> Option<String> {
    let marker = "wx_code='";
    let idx = body.find(marker)?;
    let rest = &body[idx + marker.len()..];
    let end = rest.find('\'')?;
    let code = rest[..end].trim();
    (!code.is_empty()).then(|| code.to_string())
}
