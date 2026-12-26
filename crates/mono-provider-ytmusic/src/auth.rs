//! Browser Cookie / Request Headers parsing and Google SAPISIDHASH signing.
//!
//! Users sign in by logging into `https://music.youtube.com` in their browser
//! and pasting either raw `Cookie` text, DevTools "Copy request headers", or
//! "Copy as cURL".

use rust_i18n::t;
use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

pub const YTM_ORIGIN: &str = "https://music.youtube.com";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct YtmSession {
    /// Raw Cookie header string (`k1=v1; k2=v2; ...`).
    pub cookie: String,
    /// `X-Goog-AuthUser` index (defaults to `"0"`).
    #[serde(default = "default_auth_user")]
    pub auth_user: String,
    /// Optional `X-Goog-Visitor-Id` captured from browser or responses.
    #[serde(default)]
    pub visitor_data: Option<String>,
}

fn default_auth_user() -> String {
    "0".into()
}

impl YtmSession {
    pub fn is_valid(&self) -> bool {
        !self.cookie.trim().is_empty() && self.sapisid_values().has_any()
    }

    pub fn sapisid_values(&self) -> SapisidSet {
        extract_sapisids(&self.cookie)
    }

    /// Compute the `Authorization` header required by YouTube Music InnerTube
    /// when authenticating with browser cookies.
    pub fn authorization_header(&self, origin: &str) -> Option<String> {
        let set = self.sapisid_values();
        if !set.has_any() {
            return None;
        }
        let ts = (mono_core::now_ms() / 1000) as i64;
        Some(build_authorization(ts, origin, &set))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SapisidSet {
    pub sapisid: Option<String>,
    pub sapisid_1p: Option<String>,
    pub sapisid_3p: Option<String>,
}

impl SapisidSet {
    pub fn has_any(&self) -> bool {
        self.sapisid.is_some() || self.sapisid_1p.is_some() || self.sapisid_3p.is_some()
    }
}

fn sha1_hex(input: &str) -> String {
    let mut h = Sha1::new();
    h.update(input.as_bytes());
    hex::encode(h.finalize())
}

pub fn build_authorization(ts: i64, origin: &str, set: &SapisidSet) -> String {
    let mut parts = Vec::new();
    if let Some(v) = set.sapisid.as_deref().or(set.sapisid_3p.as_deref()) {
        let hash = sha1_hex(&format!("{ts} {v} {origin}"));
        parts.push(format!("SAPISIDHASH {ts}_{hash}"));
    }
    if let Some(v) = set.sapisid_1p.as_deref() {
        let hash = sha1_hex(&format!("{ts} {v} {origin}"));
        parts.push(format!("SAPISID1PHASH {ts}_{hash}"));
    }
    if let Some(v) = set.sapisid_3p.as_deref() {
        let hash = sha1_hex(&format!("{ts} {v} {origin}"));
        parts.push(format!("SAPISID3PHASH {ts}_{hash}"));
    }
    parts.join(" ")
}

fn extract_sapisids(cookie: &str) -> SapisidSet {
    let mut set = SapisidSet::default();
    for pair in cookie.split(';') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        match k {
            "SAPISID" => set.sapisid = Some(v.to_string()),
            "__Secure-1PAPISID" => set.sapisid_1p = Some(v.to_string()),
            "__Secure-3PAPISID" => set.sapisid_3p = Some(v.to_string()),
            _ => {}
        }
    }
    set
}

/// Parse user-pasted credentials from any of:
/// 1. Raw `Cookie` value (`SID=...; SAPISID=...`)
/// 2. DevTools "Copy request headers" (multi-line `Name: Value`)
/// 3. DevTools "Copy as cURL (bash / cmd / PowerShell)"
/// 4. DevTools "Copy as fetch" JSON header lines
/// 5. Cookie-Editor JSON export (`[{"name":"...","value":"..."}]`)
/// 6. Netscape `cookies.txt` tab-separated lines
pub fn parse_pasted_credentials(raw: &str) -> Result<YtmSession> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!(t!("login.empty").into_owned());
    }

    let mut cookie: Option<String> = None;
    let mut auth_user: Option<String> = None;
    let mut visitor_data: Option<String> = None;

    // 0a. Try Cookie-Editor JSON array export.
    if trimmed.starts_with('[')
        && let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(trimmed)
    {
        let pairs: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                let name = item["name"].as_str()?.trim();
                let val = item["value"].as_str()?.trim();
                (!name.is_empty() && !val.is_empty()).then(|| format!("{name}={val}"))
            })
            .collect();
        if !pairs.is_empty() {
            cookie = Some(pairs.join("; "));
        }
    }

    // 0b. Try Netscape `cookies.txt` format (7 tab-separated columns).
    if cookie.is_none() && trimmed.contains('\t') {
        let pairs: Vec<String> = trimmed
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    return None;
                }
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() >= 7 {
                    let name = cols[5].trim();
                    let val = cols[6].trim();
                    if !name.is_empty() && !val.is_empty() {
                        return Some(format!("{name}={val}"));
                    }
                }
                None
            })
            .collect();
        if !pairs.is_empty() {
            cookie = Some(pairs.join("; "));
        }
    }

    // 1. Try cURL extraction (`-H 'cookie: ...'`, `-b '...'`, `^"cookie: ...^"`).
    if cookie.is_none() && trimmed.to_ascii_lowercase().starts_with("curl") {
        let (c, au, vd) = parse_curl(trimmed);
        cookie = c;
        auth_user = au;
        visitor_data = vd;
    }

    // 2. Try HTTP headers / fetch JSON lines.
    if cookie.is_none() {
        let headers = parse_header_lines(trimmed);
        if let Some(v) = headers.get("cookie") {
            cookie = Some(v.clone());
        }
        if let Some(v) = headers.get("x-goog-authuser") {
            auth_user = Some(v.clone());
        }
        if let Some(v) = headers.get("x-goog-visitor-id") {
            visitor_data = Some(v.clone());
        }
    }

    // 3. Fallback: treat the entire input as a raw Cookie string (possibly prefixed with `cookie:`).
    let cookie = cookie.unwrap_or_else(|| {
        let mut s = trimmed.to_string();
        if let Some(rest) = strip_prefix_ignore_ascii_case(&s, "cookie:") {
            s = rest.trim().to_string();
        }
        s.replace(['\r', '\n'], "")
    });

    let cookie = clean_cookie_string(&cookie);
    let session = YtmSession {
        cookie,
        auth_user: auth_user
            .filter(|s| !s.is_empty())
            .unwrap_or_else(default_auth_user),
        visitor_data: visitor_data.filter(|s| !s.is_empty()),
    };

    if !session.is_valid() {
        bail!(t!("login.no_google_cookie").into_owned());
    }

    Ok(session)
}

fn clean_cookie_string(raw: &str) -> String {
    let mut s = raw.trim();
    // Strip wrapping single/double quotes if pasted from JSON or shell.
    if ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
        && s.len() >= 2
    {
        s = &s[1..s.len() - 1];
    }
    s.trim().trim_end_matches(',').trim().to_string()
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn parse_header_lines(input: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in input.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        // JSON / fetch style: `"cookie": "a=1; b=2",`
        if line.starts_with('"') {
            if let Some((k, v)) = line.split_once(':') {
                let k = k.trim().trim_matches('"').to_ascii_lowercase();
                let v = v.trim().trim_end_matches(',').trim().trim_matches('"');
                if !k.is_empty() && !v.is_empty() {
                    map.insert(k, v.replace("\\\"", "\""));
                }
            }
            continue;
        }
        // Raw HTTP header: `Cookie: a=1; b=2`
        if let Some((k, v)) = line.split_once(':') {
            let k_trim = k.trim();
            // Avoid mistaking `k=v; a=http://...` (a raw cookie containing a URL) for a header line.
            if k_trim.contains('=') || k_trim.contains(' ') || k_trim.contains(';') {
                continue;
            }
            let key = k_trim.to_ascii_lowercase();
            let val = v.trim();
            if !key.is_empty() && !val.is_empty() {
                map.insert(key, val.to_string());
            }
        }
    }
    map
}

fn parse_curl(input: &str) -> (Option<String>, Option<String>, Option<String>) {
    // Normalize Windows cmd `^"` escaping and line continuations.
    let normalized = input
        .replace("^\r\n", " ")
        .replace("^\n", " ")
        .replace("\\\r\n", " ")
        .replace("\\\n", " ")
        .replace("^\"", "\"")
        .replace("^^", "^");

    let tokens = shell_split(&normalized);
    let mut cookie = None;
    let mut auth_user = None;
    let mut visitor_data = None;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        match tok {
            "-H" | "--header" => {
                if let Some(val) = tokens.get(i + 1) {
                    if let Some((k, v)) = val.split_once(':') {
                        match k.trim().to_ascii_lowercase().as_str() {
                            "cookie" => cookie = Some(v.trim().to_string()),
                            "x-goog-authuser" => auth_user = Some(v.trim().to_string()),
                            "x-goog-visitor-id" => visitor_data = Some(v.trim().to_string()),
                            _ => {}
                        }
                    }
                    i += 2;
                    continue;
                }
            }
            "-b" | "--cookie" => {
                if let Some(val) = tokens.get(i + 1) {
                    cookie = Some(val.trim().to_string());
                    i += 2;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    (cookie, auth_user, visitor_data)
}

/// Minimal shell-like tokenizer handling single quotes, double quotes, and `\"` escapes.
fn shell_split(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    cur.push(c);
                }
            }
            Some('"') => {
                if c == '\\' {
                    if let Some(&next) = chars.peek()
                        && (next == '"' || next == '\\')
                    {
                        cur.push(chars.next().unwrap());
                        continue;
                    }
                    cur.push(c);
                } else if c == '"' {
                    quote = None;
                } else {
                    cur.push(c);
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                c if c.is_whitespace() => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(c),
            },
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_raw_cookie() {
        let s = parse_pasted_credentials("SID=abc; SAPISID=12345/abcdef; __Secure-3PAPISID=xyz")
            .unwrap();
        assert!(s.is_valid());
        assert_eq!(s.auth_user, "0");
        assert_eq!(s.sapisid_values().sapisid.as_deref(), Some("12345/abcdef"));
    }

    #[test]
    fn parse_raw_headers() {
        let raw = r#"
:authority: music.youtube.com
:method: POST
cookie: SID=aaa; __Secure-3PAPISID=secret3p
x-goog-authuser: 1
x-goog-visitor-id: Cgt12345
"#;
        let s = parse_pasted_credentials(raw).unwrap();
        assert_eq!(s.auth_user, "1");
        assert_eq!(s.visitor_data.as_deref(), Some("Cgt12345"));
        assert_eq!(s.sapisid_values().sapisid_3p.as_deref(), Some("secret3p"));
    }

    #[test]
    fn parse_curl_bash() {
        let raw = r#"curl 'https://music.youtube.com/youtubei/v1/browse' \
  -H 'x-goog-authuser: 2' \
  -b 'VISITOR_INFO1_LIVE=foo; SAPISID=mysap; __Secure-1PAPISID=my1p'"#;
        let s = parse_pasted_credentials(raw).unwrap();
        assert_eq!(s.auth_user, "2");
        assert_eq!(s.sapisid_values().sapisid.as_deref(), Some("mysap"));
        assert_eq!(s.sapisid_values().sapisid_1p.as_deref(), Some("my1p"));
    }

    #[test]
    fn parse_cookie_editor_json() {
        let raw = r#"[{"name":"SID","value":"s1"},{"name":"SAPISID","value":"sap1"}]"#;
        let s = parse_pasted_credentials(raw).unwrap();
        assert_eq!(s.sapisid_values().sapisid.as_deref(), Some("sap1"));
    }

    #[test]
    fn parse_netscape_cookies_txt() {
        let raw = "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\ts1\n.youtube.com\tTRUE\t/\tTRUE\t0\t__Secure-3PAPISID\tsap3\n";
        let s = parse_pasted_credentials(raw).unwrap();
        assert_eq!(s.sapisid_values().sapisid_3p.as_deref(), Some("sap3"));
    }

    #[test]
    fn reject_missing_sapisid() {
        assert!(parse_pasted_credentials("PREF=tz=Asia.Shanghai; YSC=abc").is_err());
    }

    #[test]
    fn sapisidhash_format() {
        let set = SapisidSet {
            sapisid: Some("test_sap".into()),
            sapisid_1p: None,
            sapisid_3p: None,
        };
        let auth = build_authorization(1700000000, YTM_ORIGIN, &set);
        assert!(auth.starts_with("SAPISIDHASH 1700000000_"));
        assert_eq!(auth.len(), "SAPISIDHASH 1700000000_".len() + 40);
    }
}
