//! Messages between the host and a plugin.
//!
//! Everything is JSON, so either side may be older: unknown fields are
//! ignored, missing ones have defaults and an unknown method is answered with
//! "not supported". [`API_VERSION`] only changes when that isn't enough.

use anyhow::{Context as _, anyhow};
use mono_core::{Platform, ProviderCapabilities, SessionExpired, Unsupported};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const API_VERSION: u32 = 1;
/// The wasm custom section that holds the [`Manifest`].
pub const MANIFEST_SECTION: &str = "mono:plugin";

/// What a plugin is for. Each kind has an interface of its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// A music platform ([`mono_core::MusicProvider`]).
    #[default]
    Provider,
    /// From a newer Mono; it is listed but can't run.
    #[serde(other)]
    Unknown,
}

/// `plugin.json`: what the host has to know before it runs the plugin, and
/// how the platform presents itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The [`API_VERSION`] it was written for.
    pub api: u32,
    pub version: String,
    #[serde(default)]
    pub kind: Kind,
    /// The only servers it may talk to; `*.example.com` includes subdomains
    /// (but not `example.com` itself).
    pub hosts: Vec<String>,
    #[serde(flatten)]
    pub platform: Platform,
}

impl Manifest {
    pub fn allows(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        self.hosts.iter().any(|rule| match rule.strip_prefix('*') {
            Some(suffix) => {
                suffix.starts_with('.') && host.len() > suffix.len() && host.ends_with(suffix)
            }
            None => host == *rule,
        })
    }
}

/// [`ProviderCapabilities`] with owned login methods.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Described {
    pub requires_login: bool,
    pub login_methods: Vec<mono_core::LoginMethod>,
    pub features: mono_core::Capabilities,
}

impl From<ProviderCapabilities> for Described {
    fn from(c: ProviderCapabilities) -> Self {
        Self {
            requires_login: c.requires_login,
            login_methods: c.login_methods.to_vec(),
            features: c.features,
        }
    }
}

/// Host → plugin: run a provider method.
#[derive(Debug, Serialize, Deserialize)]
pub struct Call<A = Value> {
    pub id: u64,
    pub locale: String,
    pub method: String,
    /// The arguments as an array.
    pub args: A,
}

/// Plugin → host: the outcome of a [`Call`].
pub type Reply<T = Value> = Result<T, Failure>;

/// An error, keeping the kinds the app treats specially.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub kind: FailureKind,
    /// Outermost message first.
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FailureKind {
    /// The locale key of what isn't supported.
    Unsupported(String),
    SessionExpired(String),
    #[serde(other)]
    Other,
}

impl Failure {
    pub fn unsupported(key: &str) -> Self {
        Self {
            kind: FailureKind::Unsupported(key.into()),
            messages: Vec::new(),
        }
    }

    pub fn other(message: impl Into<String>) -> Self {
        Self {
            kind: FailureKind::Other,
            messages: vec![message.into()],
        }
    }

    pub fn from_error(e: &anyhow::Error) -> Self {
        let kind = if let Some(u) = e.downcast_ref::<Unsupported>() {
            FailureKind::Unsupported(u.0.into())
        } else if let Some(s) = e.downcast_ref::<SessionExpired>() {
            FailureKind::SessionExpired(s.0.clone())
        } else {
            FailureKind::Other
        };
        Self {
            kind,
            messages: e.chain().map(ToString::to_string).collect(),
        }
    }

    /// The error on the host's side. `key` turns a locale key into one that
    /// lives as long as the app.
    pub fn into_error(mut self, key: impl Fn(&str) -> &'static str) -> anyhow::Error {
        let inner = self.messages.pop();
        let mut error = match self.kind {
            FailureKind::Unsupported(what) => Unsupported(key(&what)).into(),
            FailureKind::SessionExpired(detail) => SessionExpired(detail).into(),
            FailureKind::Other => anyhow!(inner.unwrap_or_else(|| "plugin error".into())),
        };
        while let Some(message) = self.messages.pop() {
            error = error.context(message);
        }
        error
    }
}

/// Plugin → host: something to do while the plugin waits.
#[derive(Debug, Serialize, Deserialize)]
pub enum Operation {
    Http(crate::http::Request),
    Sleep { ms: u64 },
}

/// Plugin → host, whenever it changed: what the app asks for synchronously.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub logged_in: bool,
    pub expired: bool,
    /// Credentials were renewed and have to be saved.
    pub updated: bool,
    pub session: Option<String>,
    pub device: Option<String>,
    pub verification_url: Option<String>,
}

/// Host → plugin: how an [`Operation`] ended. Bodies follow the JSON as raw
/// bytes, so a page isn't escaped and parsed twice.
#[derive(Debug, Serialize, Deserialize)]
pub enum Outcome {
    Http {
        status: u16,
        headers: Vec<(String, String)>,
    },
    Slept,
    /// Only for requests that set a timeout of their own.
    TimedOut,
    Failed(String),
}

/// `length of the JSON (u32, little endian) | JSON | body`
pub fn pack(outcome: &Outcome, body: &[u8]) -> Vec<u8> {
    let json = serde_json::to_vec(outcome).unwrap_or_default();
    let mut out = Vec::with_capacity(4 + json.len() + body.len());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(body);
    out
}

pub fn unpack(mut bytes: Vec<u8>) -> anyhow::Result<(Outcome, Vec<u8>)> {
    let len = bytes
        .first_chunk::<4>()
        .map(|n| u32::from_le_bytes(*n) as usize)
        .context("short message")?;
    let json = bytes.get(4..4 + len).context("short message")?;
    let outcome = serde_json::from_slice(json)?;
    bytes.drain(..4 + len);
    Ok((outcome, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_matched_whole() {
        let m = Manifest {
            api: 1,
            version: "1".into(),
            kind: Kind::Provider,
            hosts: vec!["api.example.com".into(), "*.cdn.com".into()],
            platform: Platform::default(),
        };
        for ok in [
            "api.example.com",
            "API.example.com",
            "a.cdn.com",
            "a.b.cdn.com",
        ] {
            assert!(m.allows(ok), "{ok}");
        }
        for bad in [
            "example.com",
            "x.api.example.com",
            "cdn.com",
            "evilcdn.com",
            "a.cdn.com.evil.com",
            "",
        ] {
            assert!(!m.allows(bad), "{bad}");
        }
    }

    #[test]
    fn errors_keep_their_kind_and_context() {
        let key = |_: &str| "unsupported.radio";
        let round = |e: anyhow::Error| {
            let json = serde_json::to_string(&Failure::from_error(&e)).unwrap();
            serde_json::from_str::<Failure>(&json)
                .unwrap()
                .into_error(key)
        };
        let e = round(mono_core::unsupported::<()>("unsupported.radio").unwrap_err());
        assert!(mono_core::is_unsupported(&e));
        let e = round(anyhow::Error::from(SessionExpired("nav".into())).context("loading"));
        assert!(mono_core::is_session_expired(&e));
        assert_eq!(e.to_string(), "loading");
        let e = round(anyhow!("inner").context("outer"));
        assert_eq!(format!("{e:#}"), "outer: inner");
    }

    #[test]
    fn bodies_travel_raw() {
        let packed = pack(
            &Outcome::Http {
                status: 200,
                headers: vec![],
            },
            b"\x00\xffbody",
        );
        let (outcome, body) = unpack(packed).unwrap();
        assert!(matches!(outcome, Outcome::Http { status: 200, .. }));
        assert_eq!(body, b"\x00\xffbody");
        assert!(unpack(vec![9, 0, 0, 0, 1]).is_err());
    }
}
