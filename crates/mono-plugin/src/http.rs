//! HTTP for providers. Inside a plugin the host sends the request, after
//! checking the server against the plugin's manifest.

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Largest response a request accepts unless it says otherwise.
pub const DEFAULT_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: Option<String>,
    /// Fail instead of reading more than this many bytes.
    pub limit: usize,
}

impl Request {
    pub fn new(method: &str, url: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            url: url.into(),
            headers: Vec::new(),
            body: None,
            limit: DEFAULT_LIMIT,
        }
    }

    pub fn get(url: impl Into<String>) -> Self {
        Self::new("GET", url)
    }

    pub fn post(url: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            body: Some(body.into()),
            ..Self::new("POST", url)
        }
    }

    /// A POST with the fields of a form.
    pub fn form(url: impl Into<String>, fields: &[(&str, &str)]) -> Self {
        Self::post(url, encode(fields)).header("content-type", "application/x-www-form-urlencoded")
    }

    /// Append parameters to an address that has none yet.
    pub fn query(mut self, parameters: &[(&str, &str)]) -> Self {
        self.url = format!("{}?{}", self.url, encode(parameters));
        self
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn limit(mut self, bytes: usize) -> Self {
        self.limit = bytes;
        self
    }
}

fn encode(pairs: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

#[derive(Debug, Clone, Default)]
pub struct Response {
    pub status: u16,
    /// Names are lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        self.header_all(name).next()
    }

    pub fn header_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.headers
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.body)
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use super::*;
    use crate::wire::{Operation, Outcome};

    #[derive(Clone, Default)]
    pub struct Http;

    impl Http {
        pub fn new() -> Self {
            Self
        }

        pub async fn send(&self, request: Request) -> Result<Response> {
            match crate::guest::operation(Operation::Http(request)).await? {
                (Outcome::Http { status, headers }, body) => Ok(Response {
                    status,
                    headers,
                    body,
                }),
                (Outcome::Failed(e), _) => Err(anyhow::anyhow!(e)),
                (Outcome::Slept, _) => anyhow::bail!("unexpected answer to a request"),
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::*;
    use anyhow::{Context as _, bail};
    use reqwest::{Method, Url, redirect::Policy};
    use std::{sync::Arc, time::Duration};

    type Guard = Arc<dyn Fn(&Url) -> bool + Send + Sync>;

    #[derive(Clone)]
    pub struct Http {
        client: reqwest::Client,
        guard: Option<Guard>,
    }

    impl Default for Http {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Http {
        /// Any server.
        pub fn new() -> Self {
            Self::build(None)
        }

        /// Only servers `allowed` agrees to, redirects included.
        pub fn guarded(allowed: impl Fn(&Url) -> bool + Send + Sync + 'static) -> Self {
            Self::build(Some(Arc::new(allowed)))
        }

        fn build(guard: Option<Guard>) -> Self {
            let mut builder = reqwest::Client::builder()
                .gzip(true)
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(20))
                .pool_max_idle_per_host(2)
                .pool_idle_timeout(Duration::from_secs(30));
            if let Some(allowed) = guard.clone() {
                builder = builder.redirect(Policy::custom(move |next| {
                    if next.previous().len() >= 10 {
                        next.error("too many redirects")
                    } else if allowed(next.url()) {
                        next.follow()
                    } else {
                        next.error("redirected to a server the plugin may not use")
                    }
                }));
            }
            Self {
                client: builder.build().expect("http client"),
                guard,
            }
        }

        pub async fn send(&self, request: Request) -> Result<Response> {
            let url = Url::parse(&request.url).context("invalid URL")?;
            if let Some(allowed) = &self.guard
                && !allowed(&url)
            {
                bail!(
                    "the plugin may not use {}",
                    url.host_str().unwrap_or("this address")
                );
            }
            let method = Method::from_bytes(request.method.as_bytes())?;
            let mut builder = self.client.request(method, url);
            for (name, value) in &request.headers {
                builder = builder.header(name, value);
            }
            if let Some(body) = request.body {
                builder = builder.body(body);
            }
            let mut response = builder.send().await?;
            let limit = request.limit;
            if let Some(len) = response.content_length()
                && len > limit as u64
            {
                bail!("response too large ({len} bytes, limit {limit})");
            }
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .filter_map(|(n, v)| Some((n.as_str().into(), v.to_str().ok()?.into())))
                .collect();
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if body.len().saturating_add(chunk.len()) > limit {
                    bail!("response exceeded the limit of {limit} bytes");
                }
                body.extend_from_slice(&chunk);
            }
            Ok(Response {
                status,
                headers,
                body,
            })
        }
    }
}

pub use imp::Http;
