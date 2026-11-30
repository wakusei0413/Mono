//! Parsing of cookies a user (or the web login window) hands over.

use std::collections::BTreeMap;

use serde_json::Value;

/// Reads cookies from a `Cookie:` header / `k=v; k=v` string, a cURL command
/// (`-H 'cookie: …'` / `-b '…'`), a Cookie-Editor JSON export or a Netscape
/// cookies.txt. Empty values are dropped.
pub fn parse_cookie_input(raw: &str) -> BTreeMap<String, String> {
    let raw = raw.trim();
    let mut cookies = BTreeMap::new();
    if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) {
        for c in items {
            if let (Some(n), Some(v)) = (c["name"].as_str(), c["value"].as_str()) {
                cookies.insert(n.to_string(), v.to_string());
            }
        }
    } else if raw.lines().any(|l| l.split('\t').count() >= 7) {
        for l in raw.lines().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() >= 7 {
                cookies.insert(f[5].to_string(), f[6].trim().to_string());
            }
        }
    } else {
        let mut text = raw.to_string();
        let lower = raw.to_ascii_lowercase();
        if let Some(i) = lower.find("cookie:") {
            text = raw[i + 7..].to_string();
        } else if let Some(i) = lower.find(" -b ").or_else(|| lower.find(" --cookie ")) {
            text = raw[i..]
                .splitn(3, ' ')
                .nth(2)
                .unwrap_or_default()
                .to_string();
        }
        let text = text
            .trim_start_matches(['\'', '"', ' '])
            .split(['\'', '"', '\n', '\r'])
            .next()
            .unwrap_or_default();
        for part in text.split(';') {
            if let Some((k, v)) = part.split_once('=') {
                cookies.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    cookies.retain(|k, v| !k.is_empty() && !v.is_empty());
    cookies
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_and_curl() {
        let m = parse_cookie_input("Cookie: MUSIC_U=abc; __csrf=x ");
        assert_eq!(m["MUSIC_U"], "abc");
        assert_eq!(m["__csrf"], "x");
        let m = parse_cookie_input(
            "curl 'https://y.qq.com/' -H 'cookie: uin=o01; qm_keyst=Q_H' -H 'x: y'",
        );
        assert_eq!(m["uin"], "o01");
        assert_eq!(m["qm_keyst"], "Q_H");
    }

    #[test]
    fn cookie_editor_json() {
        let m = parse_cookie_input(r#"[{"name":"sp_dc","value":"v"},{"name":"e","value":""}]"#);
        assert_eq!(m.len(), 1);
        assert_eq!(m["sp_dc"], "v");
    }
}
