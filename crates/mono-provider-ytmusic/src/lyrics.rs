//! Lyrics fetching: YouTube Music InnerTube lyrics first, falling back to
//! LRCLIB for time-synced LRC lyrics when YTM only returns plain text or none.

use anyhow::Result;
use mono_core::{LyricLine, Lyrics, Track};
use mono_plugin::http::{Http, Request};
use serde_json::{Value, json};

use crate::innertube::InnerTube;
use crate::parse::runs_text;

/// How far the length of a recording on LRCLIB may be off for its timing to fit.
/// LRCLIB itself allows two seconds; ours are rounded down.
const MAX_LENGTH_DRIFT_SECS: i64 = 3;

pub async fn fetch_lyrics(it: &InnerTube, track_id: &str, meta: Option<&Track>) -> Result<Lyrics> {
    let ytm = fetch_ytm_lyrics(it, track_id).await.ok().flatten();
    if let Some(ref l) = ytm
        && l.is_synced()
    {
        return Ok(l.clone());
    }

    // Try LRCLIB for synced lyrics if we know the track title/artist.
    if let Some(track) = meta
        && let Some(lrc) = fetch_lrclib(&it.http, track).await
        && (lrc.is_synced() || ytm.as_ref().is_none_or(|y| y.is_empty()))
    {
        return Ok(lrc);
    }

    Ok(ytm.unwrap_or_default())
}

async fn fetch_ytm_lyrics(it: &InnerTube, track_id: &str) -> Result<Option<Lyrics>> {
    let next = it
        .web_remix(
            "next",
            json!({
                "videoId": track_id,
                "isAudioOnly": true,
            }),
        )
        .await?;

    let browse_id = find_lyrics_browse_id(&next);
    let Some(browse_id) = browse_id else {
        return Ok(None);
    };

    let v = it
        .web_remix("browse", json!({ "browseId": browse_id }))
        .await?;

    // 1. Timed lyrics (if YTM provides cue ranges).
    if let Some(timed) = find_key(&v, "timedLyricsData").and_then(|a| a.as_array()) {
        let mut lines = Vec::new();
        for item in timed {
            let text = item["lyricLine"].as_str().unwrap_or("").trim();
            let ms = item["cueRange"]["startTimeMilliseconds"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| item["cueRange"]["startTimeMilliseconds"].as_u64());
            if let Some(time_ms) = ms
                && !text.is_empty()
            {
                let end_ms = item["cueRange"]["endTimeMilliseconds"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .or_else(|| item["cueRange"]["endTimeMilliseconds"].as_u64());
                lines.push(LyricLine {
                    time_ms,
                    duration_ms: end_ms.map_or(0, |e| e.saturating_sub(time_ms)),
                    text: text.to_string(),
                    words: Vec::new(),
                    translation: None,
                    romaji: None,
                    is_duet_secondary: false,
                    bg_text: None,
                    bg_words: Vec::new(),
                });
            }
        }
        if !lines.is_empty() {
            return Ok(Some(Lyrics { lines }));
        }
    }

    // 2. Plain text lyrics (`musicDescriptionShelfRenderer`).
    if let Some(shelf) = find_key(&v, "musicDescriptionShelfRenderer") {
        let text = runs_text(&shelf["description"]);
        let l = Lyrics::from_plain(&text);
        if !l.is_empty() {
            return Ok(Some(l));
        }
    }

    Ok(None)
}

fn find_lyrics_browse_id(next: &Value) -> Option<String> {
    let tabs = find_key(next, "tabs")?.as_array()?;
    for tab in tabs {
        let r = &tab["tabRenderer"];
        let id = r["endpoint"]["browseEndpoint"]["browseId"].as_str();
        if let Some(id) = id
            && id.starts_with("MPLYt")
        {
            return Some(id.to_string());
        }
    }
    None
}

async fn fetch_lrclib(http: &Http, track: &Track) -> Option<Lyrics> {
    let artist = track.artists.first().map(|a| a.name.as_str()).unwrap_or("");
    if track.name.is_empty() || artist.is_empty() {
        return None;
    }

    // 1. Exact lookup via `/api/get`
    let mut params = vec![
        ("track_name", track.name.clone()),
        ("artist_name", artist.to_string()),
    ];
    if !track.album.name.is_empty() {
        params.push(("album_name", track.album.name.clone()));
    }
    if track.duration_ms > 0 {
        params.push(("duration", (track.duration_ms / 1000).to_string()));
    }

    let params: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let request = Request::get("https://lrclib.net/api/get")
        .query(&params)
        .header("user-agent", "Mono/0.1 (https://github.com/mono)")
        .timeout(std::time::Duration::from_secs(6));
    if let Ok(resp) = http.send(request).await
        && resp.ok()
        && let Ok(v) = resp.json()
        && let Some(l) = lyrics_from_lrclib_entry(&v)
    {
        return Some(l);
    }

    // 2. Search fallback via `/api/search`
    let request = Request::get("https://lrclib.net/api/search")
        .header("user-agent", "Mono/0.1 (https://github.com/mono)")
        .query(&[("track_name", track.name.as_str()), ("artist_name", artist)])
        .timeout(std::time::Duration::from_secs(6));
    let resp = http.send(request).await.ok()?;
    if !resp.ok() {
        return None;
    }
    let arr = resp.json().ok()?;
    let items = arr.as_array()?;
    let dur_secs = (track.duration_ms / 1000) as i64;

    lyrics_from_lrclib_search(items, dur_secs)
}

/// The timing of another recording (live, extended) would not fit, but its words do.
fn lyrics_from_lrclib_search(items: &[Value], dur_secs: i64) -> Option<Lyrics> {
    let drift = |item: &Value| {
        let d = item["duration"].as_f64().unwrap_or(0.0) as i64;
        if dur_secs > 0 {
            (d - dur_secs).abs()
        } else {
            0
        }
    };
    let synced = items
        .iter()
        .filter(|item| {
            item["syncedLyrics"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
        })
        .filter(|item| drift(item) <= MAX_LENGTH_DRIFT_SECS)
        .min_by_key(|item| drift(item));
    if let Some(item) = synced {
        return lyrics_from_lrclib_entry(item);
    }
    let plain = items
        .iter()
        .filter_map(|item| item["plainLyrics"].as_str())
        .find(|s| !s.trim().is_empty())?;
    Some(Lyrics::from_plain(plain)).filter(|l| !l.is_empty())
}

fn lyrics_from_lrclib_entry(v: &Value) -> Option<Lyrics> {
    if let Some(synced) = v["syncedLyrics"].as_str().filter(|s| !s.trim().is_empty()) {
        let l = Lyrics::from_lrc(synced, None);
        if !l.is_empty() {
            return Some(l);
        }
    }
    if let Some(plain) = v["plainLyrics"].as_str().filter(|s| !s.trim().is_empty()) {
        let l = Lyrics::from_plain(plain);
        if !l.is_empty() {
            return Some(l);
        }
    }
    None
}

fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(map) => {
            if let Some(found) = map.get(key) {
                return Some(found);
            }
            for val in map.values() {
                if let Some(found) = find_key(val, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for item in arr {
                if let Some(found) = find_key(item, key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_of_another_recording_is_not_used() {
        let items = [
            json!({"duration": 300.0, "syncedLyrics": "[00:01.00]live", "plainLyrics": "live"}),
            json!({"duration": 201.9, "syncedLyrics": "[00:02.00]studio"}),
        ];
        let l = lyrics_from_lrclib_search(&items, 200).unwrap();
        assert_eq!(l.lines[0].text, "studio");
        let l = lyrics_from_lrclib_search(&items, 250).unwrap();
        assert_eq!(l.lines[0].text, "live");
        assert!(!l.is_synced());
    }
}
