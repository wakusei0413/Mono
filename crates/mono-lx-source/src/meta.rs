//! Metadata parsed from LX Music custom source scripts (`@name`, `@version`, etc.)
//! and the `inited` handshake payload declared by each script.

use std::collections::BTreeMap;

use mono_core::{ProviderId, Quality};
use serde::{Deserialize, Serialize};

/// Header metadata parsed from the top `/*! ... */` comment block of an LX Music source script.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptMeta {
    pub name: String,
    pub description: String,
    pub version: String,
    pub author: String,
    pub homepage: String,
}

impl ScriptMeta {
    /// Parse `@name`, `@description`, `@version`, `@author`, `@homepage` from the script header.
    pub fn parse(script: &str) -> Self {
        let mut meta = Self::default();
        // Only scan the leading comment block (or first ~64 lines).
        let mut in_comment = false;
        let mut saw_comment = false;
        let mut current_tag: Option<&str> = None;

        for line in script.lines().take(80) {
            let trimmed = line.trim();
            if !in_comment {
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.starts_with("/*") {
                    in_comment = true;
                    saw_comment = true;
                } else if saw_comment {
                    break;
                } else {
                    // No leading block comment.
                    break;
                }
            }

            let cleaned = trimmed
                .trim_start_matches("/*!")
                .trim_start_matches("/**")
                .trim_start_matches("/*")
                .trim_end_matches("*/")
                .trim_start_matches('*')
                .trim();

            if let Some(rest) = cleaned.strip_prefix('@') {
                let mut parts = rest.splitn(2, char::is_whitespace);
                let tag = parts.next().unwrap_or("").trim();
                let val = parts.next().unwrap_or("").trim();
                match tag {
                    "name" => {
                        meta.name = val.to_string();
                        current_tag = Some("name");
                    }
                    "description" => {
                        meta.description = val.to_string();
                        current_tag = Some("description");
                    }
                    "version" => {
                        meta.version = val.to_string();
                        current_tag = Some("version");
                    }
                    "author" => {
                        meta.author = val.to_string();
                        current_tag = Some("author");
                    }
                    "homepage" => {
                        meta.homepage = val.to_string();
                        current_tag = Some("homepage");
                    }
                    _ => {
                        current_tag = None;
                    }
                }
            } else if !cleaned.is_empty() && current_tag == Some("description") {
                if !meta.description.is_empty() {
                    meta.description.push('\n');
                }
                meta.description.push_str(cleaned);
            }

            if trimmed.ends_with("*/") {
                break;
            }
        }

        if meta.name.is_empty() {
            meta.name = "LX Music Source".to_string();
        }
        meta
    }
}

/// Capabilities declared for one platform inside `lx.send(EVENT_NAMES.inited, { sources })`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeclaredSource {
    pub name: String,
    #[serde(rename = "type")]
    pub source_type: String,
    pub actions: Vec<String>,
    /// LX Music uses the spelling `qualitys`.
    #[serde(alias = "qualities")]
    pub qualitys: Vec<String>,
}

/// Payload sent by a script via `lx.send(EVENT_NAMES.inited, data)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InitPayload {
    pub status: bool,
    #[serde(rename = "openDevTools")]
    pub open_dev_tools: bool,
    pub sources: BTreeMap<String, DeclaredSource>,
}

/// Map a Mono [`ProviderId`] key to the LX Music platform code (`wy`, `tx`, `kw`, `kg`, `mg`).
pub fn mono_provider_to_lx_source(provider: ProviderId) -> Option<&'static str> {
    match provider.key() {
        "netease" => Some("wy"),
        "qqmusic" => Some("tx"),
        "kuwo" => Some("kw"),
        "kugou" => Some("kg"),
        "migu" => Some("mg"),
        _ => None,
    }
}

/// Preferred LX quality order for a Mono [`Quality`] setting (best-first, with graceful fallback).
pub fn lx_quality_candidates(quality: Quality) -> &'static [&'static str] {
    match quality {
        Quality::HiRes => &["flac24bit", "flac", "320k", "128k"],
        Quality::Lossless => &["flac", "320k", "128k"],
        Quality::Higher => &["320k", "128k"],
        Quality::Standard => &["128k"],
    }
}

/// Map an LX quality string to approximate bitrate in kbps for telemetry.
pub fn lx_quality_kbps(q: &str) -> u32 {
    match q {
        "flac24bit" => 2400,
        "flac" => 999,
        "320k" => 320,
        "128k" => 128,
        _ => 128,
    }
}

/// Format milliseconds as `MM:SS` for LX Music's `musicInfo.interval` field.
pub fn format_interval(duration_ms: u64) -> String {
    let secs = duration_ms / 1000;
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pdone_allinone_header() {
        let script = r#"/*!
 * @name 仓库音源整合
 * @description 把本仓库可用的多个音源合成一个
 * 整合音源自身不提供音源
 * @version v1.0.0
 * @author pdone
 * @homepage https://github.com/pdone/lx-music-source
 * @preserve
 */
(function () {})();
"#;
        let meta = ScriptMeta::parse(script);
        assert_eq!(meta.name, "仓库音源整合");
        assert_eq!(meta.version, "v1.0.0");
        assert_eq!(meta.author, "pdone");
        assert_eq!(meta.homepage, "https://github.com/pdone/lx-music-source");
        assert!(meta.description.contains("把本仓库可用的多个音源合成一个"));
        assert!(meta.description.contains("整合音源自身不提供音源"));
    }
}
