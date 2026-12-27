//! Experimental LX Music provider plugin for Mono (`lxmusic.monoplugin`).
//!
//! Compiles to WebAssembly (`wasm32-unknown-unknown`) like every other Mono
//! platform plugin, requires no login and no manual configuration, and resolves
//! audio streams using the upstream HTTPS resolvers from `pdone/lx-music-source`.

rust_i18n::i18n!("locales", fallback = "en");

/// The platform's key and its `plugin.json`.
pub const ID: mono_core::ProviderId = mono_core::ProviderId::from_static("lxmusic");
pub const MANIFEST: &str = include_str!("../plugin.json");
mono_plugin::export_provider!(crate::LxMusicProvider::new(), "../plugin.json");

use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use mono_core::{
    Album, Artist, Capabilities, Capability, Lyrics, MusicProvider, PlaybackRoute, Playlist,
    ProviderCapabilities, ProviderId, Quality, SearchKind, SearchPage, SearchResults, StreamSource,
    Track, TrackKey, unsupported,
};
use mono_plugin::http::{Http, Request};
use rust_i18n::t;
use serde_json::{Value, json};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";
const CYAPI_KEY: &str = "1ffdf5733f5d538760e63d7e46ba17438d9f7b9dfc18c51be1109386fd74c3a1";
const YUAFENG_KEY: &str = "3ff23523e47465224a3f48579acf41f241540ce04b6cc0b94164f37a5b6299d5";
const RESOLVE_TIMEOUT: Duration = Duration::from_millis(4500);

pub struct LxMusicProvider {
    http: Http,
}

impl Default for LxMusicProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LxMusicProvider {
    pub fn new() -> Self {
        Self { http: Http::new() }
    }

    async fn resolve_tx(&self, mid: &str, lx_quality: &str) -> Option<String> {
        // 1. cyapi.top (fast, supports 128k/320k/flac)
        if let Ok(url) = self.resolve_cyapi(mid).await {
            return Some(url);
        }
        // 2. api-v2.yuafeng.cn
        if let Ok(url) = self.resolve_yuafeng(mid, lx_quality).await {
            return Some(url);
        }
        // 3. api.vkeys.cn
        if let Ok(url) = self.resolve_vkeys(mid, lx_quality).await {
            return Some(url);
        }
        // 4. xinghai (yy.kxwa.top / yy.zddyr.top)
        for base in [
            "https://yy.kxwa.top/lx/api/",
            "https://yy.zddyr.top/lx/api/",
        ] {
            if let Ok(url) = self.resolve_xinghai(base, "tx", mid, lx_quality).await {
                return Some(url);
            }
        }
        None
    }

    async fn resolve_cyapi(&self, mid: &str) -> Result<String> {
        let req = Request::get("https://cyapi.top/API/qq_music.php")
            .query(&[("apikey", CYAPI_KEY), ("type", "json"), ("mid", mid)])
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/json")
            .timeout(RESOLVE_TIMEOUT);
        let resp = self.http.send(req).await?.checked()?;
        let body: Value = resp.json()?;
        pick_url(&body, &[&["url"], &["data", "url"], &["data", "music"]])
            .context("cyapi returned no url")
    }

    async fn resolve_yuafeng(&self, mid: &str, lx_quality: &str) -> Result<String> {
        let level = match lx_quality {
            "flac" | "flac24bit" => "SQ",
            "320k" => "HQ",
            _ => "标准",
        };
        let req = Request::get("https://api-v2.yuafeng.cn/API/qqmusic.php")
            .query(&[("type", level), ("mid", mid), ("apikey", YUAFENG_KEY)])
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/json")
            .timeout(RESOLVE_TIMEOUT);
        let resp = self.http.send(req).await?.checked()?;
        let body: Value = resp.json()?;
        pick_url(
            &body,
            &[&["data", "music"], &["music"], &["url"], &["data", "url"]],
        )
        .context("yuafeng returned no url")
    }

    async fn resolve_vkeys(&self, mid: &str, lx_quality: &str) -> Result<String> {
        let q = match lx_quality {
            "flac" | "flac24bit" => "10",
            "320k" => "8",
            _ => "6",
        };
        let req = Request::get("https://api.vkeys.cn/v2/music/tencent/geturl")
            .query(&[("mid", mid), ("quality", q)])
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/json")
            .timeout(RESOLVE_TIMEOUT);
        let resp = self.http.send(req).await?.checked()?;
        let body: Value = resp.json()?;
        pick_url(&body, &[&["data", "url"], &["url"]]).context("vkeys returned no url")
    }

    async fn resolve_xinghai(
        &self,
        base: &str,
        source: &str,
        song_id: &str,
        lx_quality: &str,
    ) -> Result<String> {
        let req = Request::get(base)
            .query(&[("source", source), ("id", song_id), ("quality", lx_quality)])
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/json")
            .timeout(RESOLVE_TIMEOUT);
        let resp = self.http.send(req).await?.checked()?;
        let body: Value = resp.json()?;
        if body.get("code").and_then(|v| v.as_i64()) != Some(200) {
            bail!("xinghai non-200");
        }
        pick_url(&body, &[&["url"], &["data", "url"]]).context("xinghai returned no url")
    }

    async fn search_vkeys(
        &self,
        keyword: &str,
        page_num: u32,
        per_page: u32,
    ) -> Result<SearchPage> {
        let page_s = page_num.to_string();
        let num_s = per_page.to_string();
        let req = Request::get("https://api.vkeys.cn/v2/music/tencent")
            .query(&[("word", keyword), ("page", &page_s), ("num", &num_s)])
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(10));
        let resp = self.http.send(req).await?.checked()?;
        let body: Value = resp.json().context("vkeys search JSON parse failed")?;
        let list = body
            .get("data")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut tracks = Vec::with_capacity(list.len());
        for item in list {
            let mid = item
                .get("mid")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let name = item
                .get("song")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if mid.is_empty() || name.is_empty() {
                continue;
            }
            let mut artists: Vec<Artist> = item
                .get("singer_list")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| {
                            let sname = s.get("name")?.as_str()?.trim();
                            if sname.is_empty() {
                                return None;
                            }
                            let sid = s
                                .get("mid")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            Some(Artist {
                                id: sid,
                                name: sname.to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if artists.is_empty()
                && let Some(s) = item.get("singer").and_then(|v| v.as_str())
            {
                for part in s.split(['/', '、']) {
                    let p = part.trim();
                    if !p.is_empty() {
                        artists.push(Artist {
                            id: String::new(),
                            name: p.to_string(),
                        });
                    }
                }
            }
            let album_name = item
                .get("album")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let cover_url = item
                .get("cover")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| s.starts_with("http"))
                .map(ToString::to_string);
            let alias = item
                .get("subtitle")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let duration_ms = item
                .get("interval")
                .and_then(|v| v.as_str())
                .map(parse_cn_interval_ms)
                .unwrap_or(0);

            tracks.push(Track {
                key: TrackKey {
                    provider: ID,
                    id: format!("tx:{mid}"),
                },
                name: name.to_string(),
                alias,
                artists,
                album: Album {
                    id: String::new(),
                    name: album_name,
                    cover_url,
                },
                duration_ms,
                vip: false,
            });
        }

        Ok(SearchPage {
            total: tracks.len() as u64,
            results: SearchResults::Tracks(tracks),
        })
    }
}

fn parse_cn_interval_ms(s: &str) -> u64 {
    // Handles formats like "4分29秒" or "04:29"
    if let Some((m, rest)) = s.split_once('分') {
        let mins = m.trim().parse::<u64>().unwrap_or(0);
        let secs = rest
            .trim_end_matches('秒')
            .trim()
            .parse::<u64>()
            .unwrap_or(0);
        return (mins * 60 + secs) * 1000;
    }
    if let Some((m, sec)) = s.split_once(':') {
        let mins = m.trim().parse::<u64>().unwrap_or(0);
        let secs = sec.trim().parse::<u64>().unwrap_or(0);
        return (mins * 60 + secs) * 1000;
    }
    0
}

fn pick_url(body: &Value, paths: &[&[&str]]) -> Option<String> {
    for path in paths {
        let mut cur = body;
        for &seg in *path {
            cur = cur.get(seg)?;
        }
        if let Some(s) = cur.as_str() {
            let trimmed = s.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn quality_candidates(quality: Quality) -> &'static [&'static str] {
    match quality {
        Quality::HiRes => &["flac", "320k", "128k"],
        Quality::Lossless => &["flac", "320k", "128k"],
        Quality::Higher => &["320k", "128k"],
        Quality::Standard => &["128k"],
    }
}

fn parse_track_id(track_id: &str) -> (&str, &str) {
    match track_id.split_once(':') {
        Some((src, id)) if matches!(src, "tx" | "wy" | "kw" | "kg" | "mg") => (src, id),
        _ => ("tx", track_id),
    }
}

#[async_trait]
impl MusicProvider for LxMusicProvider {
    fn id(&self) -> ProviderId {
        ID
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            requires_login: false,
            login_methods: &[],
            features: Capabilities::of(&[Capability::Lyrics]),
        }
    }

    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        offset: u32,
        limit: u32,
    ) -> Result<SearchPage> {
        if kind != SearchKind::Tracks {
            return Ok(SearchPage {
                total: 0,
                results: match kind {
                    SearchKind::Tracks => SearchResults::Tracks(Vec::new()),
                    SearchKind::Playlists => SearchResults::Playlists(Vec::new()),
                    SearchKind::Albums => SearchResults::Albums(Vec::new()),
                    SearchKind::Artists => SearchResults::Artists(Vec::new()),
                },
            });
        }

        let per_page = limit.clamp(1, 50);
        let page_num = (offset / per_page) + 1;
        let payload = json!({
            "comm": { "ct": "19", "cv": "1859", "uin": "0" },
            "req": {
                "method": "DoSearchForQQMusicLite",
                "module": "music.search.SearchCgiService",
                "param": {
                    "grp": 1,
                    "num_per_page": per_page,
                    "page_num": page_num,
                    "query": keyword,
                    "search_type": 0
                }
            }
        });

        let req = Request::post("https://u.y.qq.com/cgi-bin/musicu.fcg", payload.to_string())
            .header("content-type", "application/json; charset=utf-8")
            .header("Referer", "https://y.qq.com/")
            .header("User-Agent", USER_AGENT)
            .timeout(Duration::from_secs(10));
        let resp = self.http.send(req).await?.checked()?;
        let body: Value = resp.json().context("LX search JSON parse failed")?;

        let total = body
            .pointer("/req/data/meta/sum")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let list = body
            .pointer("/req/data/body/item_song")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if list.is_empty() {
            return self.search_vkeys(keyword, page_num, per_page).await;
        }

        let mut tracks = Vec::with_capacity(list.len());
        for item in list {
            let mid = item
                .get("mid")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if mid.is_empty() || name.is_empty() {
                continue;
            }

            let artists: Vec<Artist> = item
                .get("singer")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| {
                            let sname = s.get("name")?.as_str()?.trim();
                            if sname.is_empty() {
                                return None;
                            }
                            let sid = s
                                .get("mid")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            Some(Artist {
                                id: sid,
                                name: sname.to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            let album_mid = item
                .pointer("/album/mid")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let album_name = item
                .pointer("/album/name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let cover_url = (!album_mid.is_empty()).then(|| {
                format!("https://y.gtimg.cn/music/photo_new/T002R300x300M000{album_mid}.jpg")
            });

            let duration_ms = item
                .get("interval")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                .saturating_mul(1000);

            let alias = item
                .get("subtitle")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);

            tracks.push(Track {
                key: TrackKey {
                    provider: ID,
                    id: format!("tx:{mid}"),
                },
                name: name.to_string(),
                alias,
                artists,
                album: Album {
                    id: album_mid.to_string(),
                    name: album_name,
                    cover_url,
                },
                duration_ms,
                vip: false,
            });
        }

        Ok(SearchPage {
            total: total.max(tracks.len() as u64),
            results: SearchResults::Tracks(tracks),
        })
    }

    async fn playlist(&self, _id: &str) -> Result<Playlist> {
        unsupported("unsupported.playlist")
    }

    async fn stream(&self, track_id: &str, quality: Quality) -> Result<PlaybackRoute> {
        let (_source, mid) = parse_track_id(track_id);
        for &q in quality_candidates(quality) {
            if let Some(url) = self.resolve_tx(mid, q).await {
                let (bitrate, format, delivered) = match q {
                    "flac" => (999_000, "flac", Some(Quality::Lossless)),
                    "320k" => (320_000, "mp3", Some(Quality::Higher)),
                    _ => (128_000, "mp3", Some(Quality::Standard)),
                };
                return Ok(PlaybackRoute::Stream(StreamSource {
                    url,
                    headers: Vec::new(),
                    expires_at: None,
                    bitrate,
                    size: 0,
                    format: format.into(),
                    trial: false,
                    quality: delivered,
                    range_start_ms: None,
                    range_end_ms: None,
                    duration_ms: None,
                    gain_mb: None,
                    album_gain_mb: None,
                    sample_rate: None,
                    bit_depth: None,
                    channels: None,
                    decrypt: None,
                    body_offset: 0,
                }));
            }
        }
        bail!("{}", t!("lxmusic.no_stream"))
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let (_source, mid) = parse_track_id(track_id);
        let req = Request::get("https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg")
            .query(&[
                ("songmid", mid),
                ("format", "json"),
                ("nobase64", "1"),
                ("g_tk", "5381"),
            ])
            .header("Referer", "https://y.qq.com/")
            .header("User-Agent", USER_AGENT)
            .timeout(Duration::from_secs(8));
        let resp = self.http.send(req).await?.checked()?;
        let body: Value = resp.json()?;

        let lrc = body
            .get("lyric")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let trans = body
            .get("trans")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if lrc.is_empty() {
            return Ok(Lyrics::default());
        }
        Ok(Lyrics::from_lrc(lrc, trans))
    }
}
