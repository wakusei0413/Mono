//! Zero-config `MusicProvider` backed by `pdone/lx-music-source` (`allinone/latest.js`).
//!
//! No login and no manual configuration are required:
//! - Automatically downloads & caches `pdone/lx-music-source/main/allinone/latest.js`
//!   (with automatic fallback to `gh-proxy.org`).
//! - Provides track search (via anonymous QQ Music catalog metadata), full-length
//!   320k/FLAC audio streaming via the embedded LX JS runtime, and synced lyrics.
//! - Participates as a login-free platform in Mono's search and automatic VIP/no-copyright
//!   playback substitution.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use mono_core::{
    Album, Artist, Capabilities, Capability, Lyrics, MusicProvider, Platform, PlaybackRoute,
    Playlist, ProviderCapabilities, ProviderId, Quality, SearchKind, SearchPage, SearchResults,
    StreamSource, Track, TrackKey, storage, unsupported,
};
use parking_lot::Mutex;
use serde_json::json;

use crate::meta::{format_interval, lx_quality_candidates, lx_quality_kbps};
use crate::runtime::{LxMusicInfo, LxScriptRunner};

/// Stable provider key for LX Music in Mono.
pub const PROVIDER_ID: ProviderId = ProviderId::from_static("lxmusic");

const ALLINONE_URLS: &[&str] = &[
    "https://raw.githubusercontent.com/pdone/lx-music-source/main/allinone/latest.js",
    "https://gh-proxy.org/raw.githubusercontent.com/pdone/lx-music-source/main/allinone/latest.js",
];
const CACHE_FILE: &str = "allinone-latest.js";
const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(12);

/// Snowflake/music SVG icon (24x24, single-color `currentColor`) for Mono's UI.
const ICON_SVG: &str = "<svg viewBox='0 0 24 24' fill='none' stroke='currentColor' stroke-width='2' stroke-linecap='round' stroke-linejoin='round' xmlns='http://www.w3.org/2000/svg'><line x1='12' y1='2' x2='12' y2='22'/><line x1='4.93' y1='6.93' x2='19.07' y2='17.07'/><line x1='19.07' y1='6.93' x2='4.93' y2='17.07'/><polyline points='9 4 12 7 15 4'/><polyline points='9 20 12 17 15 20'/><polyline points='4 10 7 9 6 6'/><polyline points='20 14 17 15 18 18'/><polyline points='18 6 17 9 20 10'/><polyline points='6 18 7 15 4 14'/></svg>";

/// Platform descriptor registered in `mono_core::platform`.
pub fn platform_descriptor() -> Platform {
    let mut name = BTreeMap::new();
    name.insert("zh-CN".into(), "落雪音乐".into());
    name.insert("en".into(), "LX Music".into());

    let mut description = BTreeMap::new();
    description.insert(
        "zh-CN".into(),
        "免登录聚合音源，自动接入 pdone/lx-music-source 解析高音质播放链接".into(),
    );
    description.insert(
        "en".into(),
        "Login-free music source powered by pdone/lx-music-source".into(),
    );

    Platform {
        id: PROVIDER_ID.key().to_string(),
        name,
        description,
        color: "#10b981".into(),
        icon: ICON_SVG.into(),
        track_url: None,
        android_app: None,
        like_key_until: None,
        fixed_playlists: Vec::new(),
        charts_are_playlists: false,
        artist_pages: false,
        search_limit: Some(50),
        substitutes: true,
        lends_lyrics: true,
        borrows_lyrics: true,
        lyrics_are_subtitles: false,
    }
}

/// Zero-config `MusicProvider` implementation for LX Music.
pub struct LxMusicProvider {
    cache_dir: PathBuf,
    http: reqwest::Client,
    runner: tokio::sync::Mutex<Option<Arc<LxScriptRunner>>>,
    /// Cached track metadata from recent searches so `stream()` can pass full `musicInfo`.
    tracks: Mutex<HashMap<String, LxMusicInfo>>,
}

impl Default for LxMusicProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LxMusicProvider {
    pub fn new() -> Self {
        Self::with_cache_dir(storage::data_dir().join("lx-sources"))
    }

    pub fn with_cache_dir(cache_dir: PathBuf) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
            .build()
            .unwrap_or_default();
        Self {
            cache_dir,
            http,
            runner: tokio::sync::Mutex::new(None),
            tracks: Mutex::new(HashMap::new()),
        }
    }

    /// Ensure the built-in `allinone/latest.js` script is downloaded (or loaded from cache)
    /// and booted in the JS runtime.
    async fn ensure_runner(&self) -> Result<Arc<LxScriptRunner>> {
        let mut guard = self.runner.lock().await;
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }

        let cache_path = self.cache_dir.join(CACHE_FILE);
        let code = load_or_fetch_allinone(&self.http, &cache_path).await?;
        let runner = Arc::new(LxScriptRunner::spawn(code).await?);
        log::info!(
            target: "mono_lx_source",
            "LX Music source ready: {} {} (platforms: {:?})",
            runner.meta().name,
            runner.meta().version,
            runner.init().sources.keys().collect::<Vec<_>>()
        );
        *guard = Some(runner.clone());
        Ok(runner)
    }

    /// Directly resolve an external track (e.g. a VIP NetEase `wy` or QQ Music `tx` track)
    /// without needing to search first.
    pub async fn resolve_external_track(
        &self,
        source: &str,
        song_id: &str,
        music_info: LxMusicInfo,
        quality: Quality,
    ) -> Result<StreamSource> {
        let runner = self.ensure_runner().await?;
        resolve_with_runner(&runner, source, song_id, music_info, quality, 0).await
    }
}

async fn load_or_fetch_allinone(http: &reqwest::Client, cache_path: &PathBuf) -> Result<String> {
    // Use cached script if present and fresh (< 24h).
    if let Ok(meta) = tokio::fs::metadata(cache_path).await
        && let Ok(modified) = meta.modified()
        && SystemTime::now()
            .duration_since(modified)
            .is_ok_and(|age| age < CACHE_TTL)
        && let Ok(text) = tokio::fs::read_to_string(cache_path).await
        && !text.trim().is_empty()
    {
        return Ok(text);
    }

    // Try downloading the latest allinone script (GitHub raw, then gh-proxy mirror).
    let mut last_err = None;
    for url in ALLINONE_URLS {
        match http.get(*url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.text().await {
                Ok(text) if text.contains("globalThis.lx") => {
                    if let Some(parent) = cache_path.parent() {
                        let _ = tokio::fs::create_dir_all(parent).await;
                    }
                    let _ = tokio::fs::write(cache_path, text.as_bytes()).await;
                    return Ok(text);
                }
                Ok(_) => {
                    last_err = Some(anyhow!("{url} did not return a valid LX script"));
                }
                Err(e) => {
                    last_err = Some(e.into());
                }
            },
            Ok(resp) => {
                last_err = Some(anyhow!("{url} returned HTTP {}", resp.status()));
            }
            Err(e) => {
                last_err = Some(e.into());
            }
        }
    }

    // Fallback to stale cache if offline / network blocked.
    if let Ok(text) = tokio::fs::read_to_string(cache_path).await
        && !text.trim().is_empty()
    {
        log::warn!(
            target: "mono_lx_source",
            "failed to refresh allinone script, using cached copy"
        );
        return Ok(text);
    }

    Err(last_err.unwrap_or_else(|| anyhow!("failed to download pdone/lx-music-source")))
}

async fn resolve_with_runner(
    runner: &LxScriptRunner,
    source: &str,
    song_id: &str,
    music_info: LxMusicInfo,
    quality: Quality,
    duration_ms: u64,
) -> Result<StreamSource> {
    let declared = runner.init().sources.get(source);
    let candidates: Vec<&str> = lx_quality_candidates(quality)
        .iter()
        .copied()
        .filter(|q| {
            declared.is_none_or(|d| d.qualitys.is_empty() || d.qualitys.iter().any(|dq| dq == q))
        })
        .collect();

    if candidates.is_empty() {
        bail!("LX source does not support platform '{source}'");
    }

    let mut last_err = None;
    for q in candidates {
        match runner
            .resolve_music_url(source, q, music_info.clone(), RESOLVE_TIMEOUT)
            .await
        {
            Ok(url) if url.starts_with("http://") || url.starts_with("https://") => {
                let delivered_quality = match q {
                    "flac24bit" => Some(Quality::HiRes),
                    "flac" => Some(Quality::Lossless),
                    "320k" => Some(Quality::Higher),
                    "128k" => Some(Quality::Standard),
                    _ => None,
                };
                return Ok(StreamSource {
                    url,
                    headers: Vec::new(),
                    expires_at: None,
                    bitrate: (lx_quality_kbps(q) as u64) * 1000,
                    size: 0,
                    format: if q.starts_with("flac") {
                        "flac".into()
                    } else {
                        "mp3".into()
                    },
                    trial: false,
                    quality: delivered_quality,
                    range_start_ms: None,
                    range_end_ms: None,
                    duration_ms: (duration_ms > 0).then_some(duration_ms),
                    gain_mb: None,
                    album_gain_mb: None,
                    sample_rate: None,
                    bit_depth: None,
                    channels: None,
                    decrypt: None,
                    body_offset: 0,
                });
            }
            Ok(other) => {
                last_err = Some(anyhow!("invalid URL returned: {other}"));
            }
            Err(e) => {
                log::debug!(
                    target: "mono_lx_source",
                    "LX resolve {source}/{song_id} [{q}] failed: {e:#}"
                );
                last_err = Some(e);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow!("no playable URL found for {source}/{song_id}")))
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
        PROVIDER_ID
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

        let resp: serde_json::Value = self
            .http
            .post("https://u.y.qq.com/cgi-bin/musicu.fcg")
            .header("Referer", "https://y.qq.com/")
            .json(&payload)
            .send()
            .await
            .context("LX search request failed")?
            .error_for_status()?
            .json()
            .await
            .context("LX search response parse failed")?;

        let total = resp
            .pointer("/req/data/meta/sum")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let list = resp
            .pointer("/req/data/body/item_song")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut tracks = Vec::with_capacity(list.len());
        let mut cache = self.tracks.lock();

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

            let id = format!("tx:{mid}");
            let singer = artists
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(" / ");
            cache.insert(
                id.clone(),
                LxMusicInfo {
                    songmid: mid.to_string(),
                    id: mid.to_string(),
                    str_media_mid: Some(mid.to_string()),
                    hash: None,
                    name: name.to_string(),
                    singer,
                    album_name: album_name.clone(),
                    interval: format_interval(duration_ms),
                },
            );

            tracks.push(Track {
                key: TrackKey {
                    provider: PROVIDER_ID,
                    id,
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

        // Bound the in-memory metadata cache.
        if cache.len() > 2000 {
            cache.clear();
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
        let (source, raw_id) = parse_track_id(track_id);
        let cached = self.tracks.lock().get(track_id).cloned();
        let music_info = cached.unwrap_or_else(|| LxMusicInfo {
            songmid: raw_id.to_string(),
            id: raw_id.to_string(),
            str_media_mid: Some(raw_id.to_string()),
            hash: None,
            name: String::new(),
            singer: String::new(),
            album_name: String::new(),
            interval: String::new(),
        });

        let runner = self.ensure_runner().await?;
        let stream = resolve_with_runner(&runner, source, raw_id, music_info, quality, 0).await?;
        Ok(PlaybackRoute::Stream(stream))
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let (source, raw_id) = parse_track_id(track_id);
        if source != "tx" {
            return unsupported("unsupported.lyrics");
        }
        let resp: serde_json::Value = self
            .http
            .get("https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg")
            .query(&[
                ("songmid", raw_id),
                ("format", "json"),
                ("nobase64", "1"),
                ("g_tk", "5381"),
            ])
            .header("Referer", "https://y.qq.com/")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        let lrc = resp
            .get("lyric")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let trans = resp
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
