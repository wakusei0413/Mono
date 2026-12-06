//! Pure-Rust InnerTube audio stream resolution.
//!
//! Mono's audio engine (`rodio` + `symphonia-all`) natively decodes M4A/MP4
//! (AAC) streams (`itag 141` 256kbps / `itag 140` 128kbps / `itag 139` 48kbps)
//! without external decoders.
//!
//! YouTube's `IOS` and `ANDROID` adaptive URLs often return `HTTP 403 Forbidden`
//! past the init header when requested without a GVS PO Token, whereas
//! `VISIONOS` with a fresh anonymous `visitorData` returns direct M4A URLs that
//! download cleanly at full speed when `Range: bytes=0-` is sent. We also probe
//! a tiny tail slice of every candidate URL before returning it so a 403-gated
//! client automatically falls through to the next working client.

use anyhow::{Result, anyhow, bail};
use mono_core::{Quality, StreamSource};
use reqwest::header;
use rust_i18n::t;
use serde_json::{Value, json};

use crate::auth::YTM_ORIGIN;
use crate::innertube::{InnerTube, WEB_REMIX_VERSION, WEB_UA, wrap_net_err};

const VISIONOS_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";
const ANDROID_VR_UA: &str = "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip";
const IOS_UA: &str =
    "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";
const ANDROID_UA: &str = "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip";

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlayerClient {
    VisionOs,
    AndroidVr,
    Ios,
    Android,
    WebRemix,
}

impl PlayerClient {
    fn label(self) -> &'static str {
        match self {
            PlayerClient::VisionOs => "VISIONOS",
            PlayerClient::AndroidVr => "ANDROID_VR",
            PlayerClient::Ios => "IOS",
            PlayerClient::Android => "ANDROID",
            PlayerClient::WebRemix => "WEB_REMIX",
        }
    }

    fn user_agent(self) -> &'static str {
        match self {
            PlayerClient::VisionOs => VISIONOS_UA,
            PlayerClient::AndroidVr => ANDROID_VR_UA,
            PlayerClient::Ios => IOS_UA,
            PlayerClient::Android => ANDROID_UA,
            PlayerClient::WebRemix => WEB_UA,
        }
    }

    fn client_name_header(self) -> &'static str {
        match self {
            PlayerClient::VisionOs => "101",
            PlayerClient::AndroidVr => "28",
            PlayerClient::Ios => "5",
            PlayerClient::Android => "3",
            PlayerClient::WebRemix => "67",
        }
    }

    fn client_version(self) -> &'static str {
        match self {
            PlayerClient::VisionOs => "0.1",
            PlayerClient::AndroidVr => "1.65.10",
            PlayerClient::Ios => "20.10.4",
            PlayerClient::Android => "20.10.38",
            PlayerClient::WebRemix => WEB_REMIX_VERSION,
        }
    }

    fn is_authed(self) -> bool {
        matches!(self, PlayerClient::WebRemix)
    }

    fn context(self, visitor_data: Option<&str>) -> Value {
        let mut client = match self {
            PlayerClient::VisionOs => json!({
                "clientName": "VISIONOS",
                "clientVersion": self.client_version(),
                "deviceMake": "Apple",
                "deviceModel": "RealityDevice14,1",
                "osName": "visionOS",
                "osVersion": "1.3.21O771",
                "hl": "zh-CN",
            }),
            PlayerClient::AndroidVr => json!({
                "clientName": "ANDROID_VR",
                "clientVersion": self.client_version(),
                "deviceMake": "Oculus",
                "deviceModel": "Quest 3",
                "androidSdkVersion": 32,
                "osName": "Android",
                "osVersion": "12L",
                "hl": "zh-CN",
            }),
            PlayerClient::Ios => json!({
                "clientName": "IOS",
                "clientVersion": self.client_version(),
                "deviceMake": "Apple",
                "deviceModel": "iPhone16,2",
                "osName": "iPhone",
                "osVersion": "18.3.2.22D82",
                "hl": "zh-CN",
            }),
            PlayerClient::Android => json!({
                "clientName": "ANDROID",
                "clientVersion": self.client_version(),
                "androidSdkVersion": 34,
                "osName": "Android",
                "osVersion": "14",
                "hl": "zh-CN",
            }),
            PlayerClient::WebRemix => json!({
                "clientName": "WEB_REMIX",
                "clientVersion": self.client_version(),
                "hl": "zh-CN",
                "userAgent": WEB_UA,
            }),
        };
        if let Some(vd) = visitor_data
            && let Value::Object(map) = &mut client
        {
            map.insert("visitorData".into(), Value::String(vd.to_string()));
        }
        json!({ "client": client })
    }
}

#[derive(Debug, Clone)]
struct CandidateFormat {
    itag: u64,
    url: String,
    bitrate: u64,
    size: u64,
    mime: String,
    duration_ms: Option<u64>,
}

pub async fn resolve_stream(
    it: &InnerTube,
    video_id: &str,
    quality: Quality,
) -> Result<StreamSource> {
    let clients: &[PlayerClient] = &[
        PlayerClient::VisionOs,
        PlayerClient::AndroidVr,
        PlayerClient::Ios,
        PlayerClient::Android,
        PlayerClient::WebRemix,
    ];

    let mut anon_vd = it.anonymous_visitor_data(false).await;
    let mut refreshed_anon_vd = false;
    let mut last_reason = None;

    for &client in clients {
        let mut attempts = 0;
        loop {
            attempts += 1;
            let vd = if client.is_authed() {
                it.current_visitor_data()
            } else {
                anon_vd.clone()
            };

            match fetch_player(it, client, video_id, vd.as_deref()).await {
                Ok(v) => {
                    let status = v["playabilityStatus"]["status"].as_str().unwrap_or("");
                    if status != "OK" {
                        let reason = v["playabilityStatus"]["reason"]
                            .as_str()
                            .unwrap_or(status)
                            .to_string();
                        log::debug!(
                            "ytm player {} unplayable for {video_id}: {status} ({reason})",
                            client.label()
                        );
                        // A stale anonymous visitorData can make VISIONOS return UNPLAYABLE;
                        // refresh it once and retry the primary client.
                        if client == PlayerClient::VisionOs && attempts == 1 && !refreshed_anon_vd {
                            refreshed_anon_vd = true;
                            anon_vd = it.anonymous_visitor_data(true).await;
                            if anon_vd.is_some() {
                                continue;
                            }
                        }
                        last_reason = Some(reason);
                        break;
                    }
                    let formats = collect_direct_m4a_formats(&v);
                    if let Some(chosen) = pick_format(&formats, quality) {
                        // Probe a tiny slice near the end of the file: PO-token-gated
                        // streams allow bytes=0-1023 but reject actual media bytes with 403.
                        if !probe_stream_ok(it, &chosen.url, client.user_agent(), chosen.size).await
                        {
                            log::debug!(
                                "ytm stream from {} failed tail probe (403/rejected) for {video_id}, trying fallback",
                                client.label()
                            );
                            last_reason = Some(t!("stream.rejected").into_owned());
                            break;
                        }
                        let expires_at = extract_expire_ms(&chosen.url);
                        let delivered_quality = if chosen.itag == 141 || chosen.bitrate >= 200_000 {
                            Some(Quality::Higher)
                        } else {
                            Some(Quality::Standard)
                        };
                        log::debug!(
                            "ytm stream resolved via {} for {video_id}: itag={} br={} mime={}",
                            client.label(),
                            chosen.itag,
                            chosen.bitrate,
                            chosen.mime
                        );
                        let duration_ms = chosen.duration_ms.or_else(|| {
                            v["videoDetails"]["lengthSeconds"]
                                .as_str()
                                .and_then(|s| s.parse::<u64>().ok())
                                .or_else(|| v["videoDetails"]["lengthSeconds"].as_u64())
                                .filter(|&s| s > 0)
                                .map(|s| s * 1000)
                        });
                        return Ok(StreamSource {
                            url: chosen.url.clone(),
                            // `Range: bytes=0-` avoids YouTube's plain-GET throttling and
                            // downloads the entire M4A stream at full CDN speed (HTTP 206).
                            headers: vec![
                                ("User-Agent".into(), client.user_agent().into()),
                                ("Range".into(), "bytes=0-".into()),
                            ],
                            expires_at,
                            bitrate: chosen.bitrate,
                            size: chosen.size,
                            format: "m4a".into(),
                            trial: false,
                            quality: delivered_quality,
                            range_start_ms: None,
                            range_end_ms: None,
                            duration_ms,
                            gain_mb: v["playerConfig"]["audioConfig"]["loudnessDb"]
                                .as_f64()
                                .and_then(|l| mono_core::loudness_db_gain_mb(l as f32)),
                            ..Default::default()
                        });
                    }
                    last_reason = Some(t!("stream.no_m4a").into_owned());
                    break;
                }
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("代理") || msg.contains("梯子") {
                        return Err(e);
                    }
                    log::debug!("ytm player {} error for {video_id}: {e}", client.label());
                    last_reason = Some(msg);
                    break;
                }
            }
        }
    }

    bail!(
        t!(
            "stream.fetch_failed",
            reason = last_reason.unwrap_or_else(|| t!("stream.no_source").into_owned())
        )
        .into_owned()
    )
}

async fn fetch_player(
    it: &InnerTube,
    client: PlayerClient,
    video_id: &str,
    visitor_data: Option<&str>,
) -> Result<Value> {
    let body = json!({
        "context": client.context(visitor_data),
        "videoId": video_id,
        "racyCheckOk": true,
        "contentCheckOk": true,
    });
    let url = match client {
        PlayerClient::WebRemix => "https://music.youtube.com/youtubei/v1/player?prettyPrint=false",
        _ => "https://www.youtube.com/youtubei/v1/player?prettyPrint=false",
    };

    let mut req = it
        .http
        .post(url)
        .header(header::USER_AGENT, client.user_agent())
        .header(header::CONTENT_TYPE, "application/json")
        .header("X-YouTube-Client-Name", client.client_name_header())
        .header("X-YouTube-Client-Version", client.client_version());

    if let Some(vd) = visitor_data {
        req = req.header("X-Goog-Visitor-Id", vd);
    }
    if client.is_authed() {
        let session = it.session.lock().clone();
        if session.is_valid() {
            req = req
                .header(header::COOKIE, &session.cookie)
                .header(header::ORIGIN, YTM_ORIGIN)
                .header("X-Origin", YTM_ORIGIN)
                .header("X-Goog-AuthUser", &session.auth_user);
            if let Some(auth) = session.authorization_header(YTM_ORIGIN) {
                req = req.header(header::AUTHORIZATION, auth);
            }
        }
    }

    let resp = req.json(&body).send().await.map_err(wrap_net_err)?;
    let status = resp.status();
    let text = resp.text().await.map_err(wrap_net_err)?;
    let v: Value = serde_json::from_str(&text).map_err(|e| {
        anyhow!(t!("stream.player_parse_failed", status = status, error = e).into_owned())
    })?;
    if client.is_authed() {
        it.absorb_visitor_data(&v);
    }
    Ok(v)
}

/// Verify that `googlevideo.com` actually serves media bytes (not HTTP 403)
/// by requesting a 1 KB slice near the tail of the stream.
async fn probe_stream_ok(it: &InnerTube, url: &str, user_agent: &str, size: u64) -> bool {
    let range = if size > 4096 {
        let start = size - 2048;
        let end = size - 1;
        format!("bytes={start}-{end}")
    } else {
        "bytes=0-1023".to_string()
    };
    let Ok(resp) = it
        .http
        .get(url)
        .header(header::USER_AGENT, user_agent)
        .header(header::RANGE, range)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
    else {
        return false;
    };
    resp.status().is_success()
}

fn collect_direct_m4a_formats(v: &Value) -> Vec<CandidateFormat> {
    let mut out = Vec::new();
    let Some(arr) = v["streamingData"]["adaptiveFormats"].as_array() else {
        return out;
    };
    for f in arr {
        let Some(url) = f["url"].as_str().filter(|u| !u.is_empty()) else {
            continue;
        };
        let mime = f["mimeType"].as_str().unwrap_or("");
        if !mime.starts_with("audio/mp4") {
            continue;
        }
        let itag = f["itag"].as_u64().unwrap_or(0);
        let bitrate = f["averageBitrate"]
            .as_u64()
            .or_else(|| f["bitrate"].as_u64())
            .unwrap_or(0);
        let size = f["contentLength"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| f["contentLength"].as_u64())
            .unwrap_or(0);
        let duration_ms = f["approxDurationMs"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| f["approxDurationMs"].as_u64())
            .filter(|&ms| ms > 0);
        out.push(CandidateFormat {
            itag,
            url: url.to_string(),
            bitrate,
            size,
            mime: mime.to_string(),
            duration_ms,
        });
    }
    out.sort_by_key(|f| f.bitrate);
    out
}

fn pick_format(formats: &[CandidateFormat], quality: Quality) -> Option<&CandidateFormat> {
    if formats.is_empty() {
        return None;
    }
    match quality {
        Quality::Standard => formats
            .iter()
            .find(|f| f.itag == 140)
            .or_else(|| formats.iter().find(|f| f.bitrate >= 96_000))
            .or_else(|| formats.last()),
        Quality::Higher | Quality::Lossless | Quality::HiRes => formats
            .iter()
            .find(|f| f.itag == 141)
            .or_else(|| formats.last()),
    }
}

/// Extract the `expire` query parameter (unix seconds) from a Google Video URL
/// and return it as unix milliseconds.
pub fn extract_expire_ms(url: &str) -> Option<u64> {
    let parsed = url::Url::parse(url).ok()?;
    for (k, v) in parsed.query_pairs() {
        if k == "expire"
            && let Ok(secs) = v.parse::<u64>()
        {
            return Some(secs.saturating_mul(1000));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expire_query_parsing() {
        let u = "https://rr1---sn.googlevideo.com/videoplayback?expire=1730000000&itag=140";
        assert_eq!(extract_expire_ms(u), Some(1_730_000_000_000));
    }

    #[test]
    fn quality_selection_prefers_141_for_higher_and_140_for_standard() {
        let formats = vec![
            CandidateFormat {
                itag: 139,
                url: "u139".into(),
                bitrate: 48_000,
                size: 1,
                mime: "audio/mp4".into(),
                duration_ms: None,
            },
            CandidateFormat {
                itag: 140,
                url: "u140".into(),
                bitrate: 128_000,
                size: 2,
                mime: "audio/mp4".into(),
                duration_ms: None,
            },
            CandidateFormat {
                itag: 141,
                url: "u141".into(),
                bitrate: 256_000,
                size: 3,
                mime: "audio/mp4".into(),
                duration_ms: None,
            },
        ];
        assert_eq!(pick_format(&formats, Quality::Standard).unwrap().itag, 140);
        assert_eq!(pick_format(&formats, Quality::Higher).unwrap().itag, 141);
    }
}
