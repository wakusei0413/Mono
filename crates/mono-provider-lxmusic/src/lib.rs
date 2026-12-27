//! Experimental LX Music provider plugin for Mono (`lxmusic.monoplugin`).
//!
//! Compiles to WebAssembly (`wasm32-unknown-unknown`) like every other Mono
//! platform plugin, requires no login and no manual configuration, and works
//! standalone (Home, Daily Mix, Radio, Charts, Playlists, Search, Hot Searches,
//! Stream, Lyrics) as well as a fallback substitute for other platforms.

rust_i18n::i18n!("locales", fallback = "en");

/// The platform's key and its `plugin.json`.
pub const ID: mono_core::ProviderId = mono_core::ProviderId::from_static("lxmusic");
pub const MANIFEST: &str = include_str!("../plugin.json");
mono_plugin::export_provider!(crate::LxMusicProvider::new(), "../plugin.json");

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use futures::FutureExt as _;
use futures::future::select_ok;
use mono_core::{
    Album, Artist, Capabilities, Capability, Chart, ChartEntry, ChartSummary, HomeSection, Lyrics,
    MusicProvider, PlaybackRoute, Playlist, PlaylistSummary, ProviderCapabilities, ProviderId,
    Quality, SearchKind, SearchPage, SearchResults, StreamSource, Track, TrackKey, clean_keywords,
};
use mono_plugin::http::{Http, Request};
use parking_lot::Mutex;
use rust_i18n::t;
use serde_json::{Value, json};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";
const CYAPI_KEY: &str = "1ffdf5733f5d538760e63d7e46ba17438d9f7b9dfc18c51be1109386fd74c3a1";
const YUAFENG_KEY: &str = "3ff23523e47465224a3f48579acf41f241540ce04b6cc0b94164f37a5b6299d5";
const RESOLVE_TIMEOUT: Duration = Duration::from_millis(3000);
const STREAM_CACHE_TTL_MS: u64 = 3 * 60 * 1000;

/// Public QQ Music charts used for Home discovery, Daily Mix, Radio, and Charts.
const CHARTS: &[(&str, &str, &str)] = &[
    (
        "26",
        "巅峰榜·热歌",
        "https://y.gtimg.cn/music/photo_new/T003R300x300M0000009J6z53razCu.jpg",
    ),
    (
        "27",
        "巅峰榜·新歌",
        "https://y.gtimg.cn/music/photo_new/T003R300x300M000003ylUCq1G11r3.jpg",
    ),
    (
        "4",
        "巅峰榜·流行指数",
        "https://y.gtimg.cn/music/photo_new/T003R300x300M000002i6bEo2y8kOI.jpg",
    ),
    (
        "62",
        "飙升榜",
        "https://y.gtimg.cn/music/photo_new/T003R300x300M000000UHmtt3vrZiQ.jpg",
    ),
    (
        "3",
        "巅峰榜·欧美",
        "https://y.gtimg.cn/music/photo_new/T003R300x300M000000U6lDw3FSUQE.jpg",
    ),
    (
        "17",
        "巅峰榜·日本",
        "https://y.gtimg.cn/music/photo_new/T003R300x300M000000tWJQQ17UcPw.jpg",
    ),
];

/// Resolved `(url, quality_tag, fetched_at_ms)` keyed by `(mid, quality_tag)`.
type StreamCache = HashMap<(String, &'static str), (String, &'static str, u64)>;

pub struct LxMusicProvider {
    http: Http,
    /// Short-lived.
    stream_cache: Mutex<StreamCache>,
    /// Lyrics piggybacked from `yuafeng` responses so `lyrics()` is often instant.
    lyrics_cache: Mutex<HashMap<String, String>>,
}

impl Default for LxMusicProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LxMusicProvider {
    pub fn new() -> Self {
        Self {
            http: Http::new(),
            stream_cache: Mutex::new(HashMap::new()),
            lyrics_cache: Mutex::new(HashMap::new()),
        }
    }

    async fn fetch_toplist(
        &self,
        topid: &str,
        begin: u32,
        num: u32,
    ) -> Result<(String, Option<String>, Option<String>, Vec<Track>)> {
        let begin_s = begin.to_string();
        let num_s = num.to_string();
        let req = Request::get("https://c.y.qq.com/v8/fcg-bin/fcg_v8_toplist_cp.fcg")
            .query(&[
                ("topid", topid),
                ("format", "json"),
                ("song_begin", &begin_s),
                ("song_num", &num_s),
            ])
            .header("Referer", "https://y.qq.com/")
            .header("User-Agent", USER_AGENT)
            .timeout(Duration::from_secs(10));
        let resp = self.http.send(req).await?.checked()?;
        let body: Value = resp.json().context("toplist JSON parse failed")?;

        let name = body
            .pointer("/topinfo/ListName")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("热门榜单")
            .to_string();
        let cover = body
            .pointer("/topinfo/pic_v12")
            .or_else(|| body.pointer("/topinfo/pic_album"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().replace("http://", "https://"))
            .filter(|s| s.starts_with("https://"));
        let desc = body
            .pointer("/topinfo/info")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let list = body
            .get("songlist")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut tracks = Vec::with_capacity(list.len());
        for entry in list {
            let Some(data) = entry.get("data") else {
                continue;
            };
            let mid = data
                .get("songmid")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let title = data
                .get("songname")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if mid.is_empty() || title.is_empty() {
                continue;
            }
            let artists: Vec<Artist> = data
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
            let album_mid = data
                .get("albummid")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let album_name = data
                .get("albumname")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let cover_url = (!album_mid.is_empty()).then(|| {
                format!("https://y.gtimg.cn/music/photo_new/T002R300x300M000{album_mid}.jpg")
            });
            let duration_ms = data
                .get("interval")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                .saturating_mul(1000);
            let alias = data
                .get("albumdesc")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);

            tracks.push(Track {
                key: TrackKey {
                    provider: ID,
                    id: format!("tx:{mid}"),
                },
                name: title.to_string(),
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
        Ok((name, cover, desc, tracks))
    }

    /// Race all fast HTTPS resolvers concurrently; the first valid URL wins immediately.
    async fn resolve_tx(&self, mid: &str, lx_quality: &str) -> Option<String> {
        let fast = vec![
            self.resolve_yuafeng(mid, lx_quality).boxed(),
            self.resolve_cyapi(mid).boxed(),
            self.resolve_vkeys(mid, lx_quality).boxed(),
        ];
        if let Ok((url, _)) = select_ok(fast).await {
            return Some(url);
        }
        // Last-resort concurrent fallback on Xinghai mirrors.
        let fallback = vec![
            self.resolve_xinghai("https://yy.kxwa.top/lx/api/", "tx", mid, lx_quality)
                .boxed(),
            self.resolve_xinghai("https://yy.zddyr.top/lx/api/", "tx", mid, lx_quality)
                .boxed(),
        ];
        select_ok(fallback).await.ok().map(|(url, _)| url)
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
        if let Some(lrc) = body
            .pointer("/data/lyric")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mut cache = self.lyrics_cache.lock();
            if cache.len() > 200 {
                cache.clear();
            }
            cache.insert(mid.to_string(), lrc.to_string());
        }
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
                .map(|s| s.replace("http://", "https://"));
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

fn shuffle<T>(items: &mut [T]) {
    let n = items.len();
    for i in (1..n).rev() {
        let j = mono_plugin::random::below((i + 1) as u32) as usize;
        items.swap(i, j);
    }
}

fn parse_cn_interval_ms(s: &str) -> u64 {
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

fn build_stream_source(url: String, q: &str) -> StreamSource {
    let path_lower = url.split('?').next().unwrap_or(&url).to_ascii_lowercase();
    let format = if path_lower.ends_with(".flac") {
        "flac"
    } else if path_lower.ends_with(".m4a") {
        "m4a"
    } else if path_lower.ends_with(".ogg") {
        "ogg"
    } else {
        "mp3"
    };
    let (bitrate, delivered) = match (format, q) {
        ("flac", _) => (999_000, Some(Quality::Lossless)),
        (_, "320k") | (_, "flac") => (320_000, Some(Quality::Higher)),
        _ => (128_000, Some(Quality::Standard)),
    };
    StreamSource {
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
            features: Capabilities::of(&[
                Capability::Home,
                Capability::Daily,
                Capability::Radio,
                Capability::Charts,
                Capability::Lyrics,
            ]),
        }
    }

    async fn hot_searches(&self) -> Result<Vec<String>> {
        let req = Request::get("https://c.y.qq.com/splcloud/fcgi-bin/gethotkey.fcg")
            .query(&[("format", "json")])
            .header("Referer", "https://y.qq.com/")
            .header("User-Agent", USER_AGENT)
            .timeout(Duration::from_secs(6));
        let resp = self.http.send(req).await?.checked()?;
        let body: Value = resp.json()?;
        let items = body
            .pointer("/data/hotkey")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.get("k").and_then(|v| v.as_str()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok(clean_keywords(items, 12))
    }

    async fn search_suggestions(&self, keyword: &str) -> Result<Vec<String>> {
        let req = Request::get("https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg")
            .query(&[("key", keyword), ("format", "json")])
            .header("Referer", "https://y.qq.com/")
            .header("User-Agent", USER_AGENT)
            .timeout(Duration::from_secs(5));
        let resp = self.http.send(req).await?.checked()?;
        let body: Value = resp.json()?;
        let mut raw = Vec::new();
        for section in ["song", "singer", "album"] {
            if let Some(arr) = body
                .pointer(&format!("/data/{section}/itemlist"))
                .and_then(|v| v.as_array())
            {
                for item in arr {
                    if let Some(name) = item.get("name").and_then(|v| v.as_str()) {
                        raw.push(name.to_string());
                    }
                }
            }
        }
        Ok(clean_keywords(raw, 10))
    }

    async fn home(&self) -> Result<Vec<HomeSection>> {
        let offset = mono_plugin::random::below(40);
        let (hot_res, new_res) = futures::join!(
            self.fetch_toplist("26", offset, 30),
            self.fetch_toplist("27", 0, 20),
        );
        let mut tracks = Vec::new();
        if let Ok((_, _, _, mut hot)) = hot_res {
            tracks.append(&mut hot);
        }
        if let Ok((_, _, _, mut new_songs)) = new_res {
            tracks.append(&mut new_songs);
        }
        shuffle(&mut tracks);
        tracks.truncate(20);

        let playlists: Vec<PlaylistSummary> = CHARTS
            .iter()
            .map(|&(id, name, cover)| PlaylistSummary {
                id: format!("chart:{id}"),
                name: name.to_string(),
                cover_url: Some(cover.to_string()),
                play_count: 0,
                track_count: 100,
                creator: None,
                is_liked: false,
            })
            .collect();

        let mut sections = vec![HomeSection::DailyHero {
            title: t!("lxmusic.daily_title").into_owned(),
            subtitle: t!("lxmusic.daily_subtitle").into_owned(),
        }];
        if !tracks.is_empty() {
            sections.push(HomeSection::TrackGrid {
                title: t!("lxmusic.home_random_tracks").into_owned(),
                items: tracks,
            });
        }
        sections.push(HomeSection::PlaylistGrid {
            title: t!("lxmusic.home_charts").into_owned(),
            items: playlists,
        });
        Ok(sections)
    }

    async fn home_more(&self, page: u32) -> Result<Vec<HomeSection>> {
        let &(topid, _, _) = &CHARTS[(page as usize) % CHARTS.len()];
        let offset = ((page / CHARTS.len() as u32) * 20) % 80;
        let (_, _, _, mut tracks) = self.fetch_toplist(topid, offset, 20).await?;
        shuffle(&mut tracks);
        if tracks.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![HomeSection::TrackGrid {
            title: t!("lxmusic.home_random_tracks").into_owned(),
            items: tracks,
        }])
    }

    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        let offset = mono_plugin::random::below(50);
        let (hot_res, surge_res) = futures::join!(
            self.fetch_toplist("26", offset, 25),
            self.fetch_toplist("62", 0, 25),
        );
        let mut tracks = Vec::new();
        if let Ok((_, _, _, mut hot)) = hot_res {
            tracks.append(&mut hot);
        }
        if let Ok((_, _, _, mut surge)) = surge_res {
            tracks.append(&mut surge);
        }
        shuffle(&mut tracks);
        tracks.truncate(30);
        Ok(tracks)
    }

    async fn radio(&self, _seed: Option<&str>) -> Result<Vec<Track>> {
        let idx = mono_plugin::random::below(CHARTS.len() as u32) as usize;
        let &(topid, _, _) = &CHARTS[idx];
        let offset = mono_plugin::random::below(60);
        let (_, _, _, mut tracks) = self.fetch_toplist(topid, offset, 20).await?;
        shuffle(&mut tracks);
        Ok(tracks)
    }

    async fn charts(&self) -> Result<Vec<ChartSummary>> {
        let hint = t!("lxmusic.chart_update_daily").into_owned();
        Ok(CHARTS
            .iter()
            .map(|&(id, name, cover)| ChartSummary {
                id: id.to_string(),
                name: name.to_string(),
                cover_url: Some(cover.to_string()),
                update_hint: Some(hint.clone()),
                play_count: 0,
            })
            .collect())
    }

    async fn chart(&self, id: &str) -> Result<Chart> {
        let topid = id.strip_prefix("chart:").unwrap_or(id);
        let (name, cover, description, tracks) = self.fetch_toplist(topid, 0, 100).await?;
        let entries = tracks
            .into_iter()
            .enumerate()
            .map(|(i, track)| ChartEntry {
                rank: (i + 1) as u32,
                trend: None,
                track,
            })
            .collect();
        Ok(Chart {
            summary: ChartSummary {
                id: topid.to_string(),
                name,
                cover_url: cover,
                update_hint: Some(t!("lxmusic.chart_update_daily").into_owned()),
                play_count: 0,
            },
            description,
            entries,
        })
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
        if let Ok(resp) = self.http.send(req).await
            && let Ok(resp) = resp.checked()
            && let Ok(body) = resp.json()
        {
            let total = body
                .pointer("/req/data/meta/sum")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let list = body
                .pointer("/req/data/body/item_song")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if !list.is_empty() {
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
                        format!(
                            "https://y.gtimg.cn/music/photo_new/T002R300x300M000{album_mid}.jpg"
                        )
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
                return Ok(SearchPage {
                    total: total.max(tracks.len() as u64),
                    results: SearchResults::Tracks(tracks),
                });
            }
        }

        self.search_vkeys(keyword, page_num, per_page).await
    }

    async fn playlist(&self, id: &str) -> Result<Playlist> {
        let topid = id.strip_prefix("chart:").unwrap_or(id);
        let (name, cover, description, tracks) = self.fetch_toplist(topid, 0, 100).await?;
        let track_count = tracks.len() as u64;
        Ok(Playlist {
            summary: PlaylistSummary {
                id: id.to_string(),
                name,
                cover_url: cover,
                play_count: 0,
                track_count,
                creator: None,
                is_liked: false,
            },
            description,
            tracks,
        })
    }

    async fn stream(&self, track_id: &str, quality: Quality) -> Result<PlaybackRoute> {
        let (_source, mid) = parse_track_id(track_id);
        let primary_q = match quality {
            Quality::HiRes | Quality::Lossless => "flac",
            Quality::Higher => "320k",
            Quality::Standard => "128k",
        };
        let now = mono_core::now_ms();
        if let Some((url, q, at)) = self
            .stream_cache
            .lock()
            .get(&(mid.to_string(), primary_q))
            .cloned()
            && now.saturating_sub(at) < STREAM_CACHE_TTL_MS
        {
            return Ok(PlaybackRoute::Stream(build_stream_source(url, q)));
        }

        // Try the requested quality first; if lossless fails, fall back once to 320k.
        let resolved = if let Some(url) = self.resolve_tx(mid, primary_q).await {
            Some((url, primary_q))
        } else if primary_q == "flac" {
            self.resolve_tx(mid, "320k").await.map(|u| (u, "320k"))
        } else {
            None
        };

        if let Some((url, q)) = resolved {
            let mut cache = self.stream_cache.lock();
            if cache.len() > 200 {
                cache.clear();
            }
            cache.insert((mid.to_string(), primary_q), (url.clone(), q, now));
            return Ok(PlaybackRoute::Stream(build_stream_source(url, q)));
        }
        bail!("{}", t!("lxmusic.no_stream"))
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let (_source, mid) = parse_track_id(track_id);
        if let Some(lrc) = self.lyrics_cache.lock().get(mid).cloned() {
            return Ok(Lyrics::from_lrc(&lrc, None));
        }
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
