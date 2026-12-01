//! JSON -> `mono_core` domain model parsers for YouTube Music InnerTube
//! (`WEB_REMIX`) and YouTube (`WEB`) responses.

use rust_i18n::t;
use std::collections::HashMap;

use mono_core::{
    Album, AlbumSummary, Artist, ArtistSummary, ChartSummary, Comment, HomeSection, Playlist,
    PlaylistSummary, ProviderId, Track, TrackKey, UserProfile,
};
use serde_json::Value;

// --------------------------------------------------------------- helpers

pub fn runs_text(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(s) = v["simpleText"].as_str() {
        return s.to_string();
    }
    let Some(runs) = v["runs"].as_array() else {
        return String::new();
    };
    let mut out = String::new();
    for r in runs {
        if let Some(t) = r["text"].as_str() {
            out.push_str(t);
        }
    }
    out
}

pub fn best_thumbnail(v: &Value) -> Option<String> {
    let list = v["thumbnails"]
        .as_array()
        .or_else(|| v["thumbnail"]["thumbnails"].as_array())
        .or_else(|| v["musicThumbnailRenderer"]["thumbnail"]["thumbnails"].as_array())
        .or_else(|| v["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"].as_array())
        .or_else(|| {
            v["thumbnailRenderer"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"].as_array()
        })
        .or_else(|| {
            v["foregroundThumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"].as_array()
        })
        .or_else(|| v["croppedSquareThumbnailRenderer"]["thumbnail"]["thumbnails"].as_array())?;
    let best = list
        .iter()
        .filter_map(|t| {
            let url = t["url"].as_str().filter(|s| !s.is_empty())?;
            let w = t["width"].as_u64().unwrap_or(0);
            let h = t["height"].as_u64().unwrap_or(0);
            Some((w * h, url))
        })
        .max_by_key(|(area, _)| *area)
        .map(|(_, url)| url)?;
    Some(normalize_thumb_url(best))
}

/// Normalize Google CDN thumbnail URLs to a crisp default size (`w544-h544`)
/// while preserving compatibility with `widgets::thumb` dynamic resizing.
pub fn normalize_thumb_url(url: &str) -> String {
    let url = if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_string()
    };
    if (url.contains("lh3.googleusercontent.com") || url.contains("yt3.ggpht.com"))
        && let Some(eq) = url.rfind('=')
    {
        let suffix = &url[eq + 1..];
        if suffix.starts_with('w') || suffix.starts_with('s') {
            return format!("{}=w544-h544-l90-rj", &url[..eq]);
        }
    }
    url
}

/// Parse `mm:ss` or `hh:mm:ss` into milliseconds.
pub fn parse_duration_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() || !s.contains(':') {
        return None;
    }
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let nums: Option<Vec<u64>> = parts.iter().map(|p| p.trim().parse::<u64>().ok()).collect();
    let nums = nums?;
    let secs = match nums.as_slice() {
        [m, s] => m.checked_mul(60)?.checked_add(*s)?,
        [h, m, s] => h
            .checked_mul(3600)?
            .checked_add(m.checked_mul(60)?)?
            .checked_add(*s)?,
        _ => return None,
    };
    Some(secs * 1000)
}

/// Parse localized human counts such as `"1.2万次播放"`, `"3.4M views"`,
/// `"12 首歌曲"`, `"42 songs"`, `"1,234"`.
pub fn parse_count(s: &str) -> Option<u64> {
    let cleaned = s.replace([',', ' '], "");
    // Find the first numeric token (digits with optional decimal point).
    let start = cleaned.find(|c: char| c.is_ascii_digit())?;
    let rest = &cleaned[start..];
    let mut end = 0;
    let mut saw_dot = false;
    for (idx, ch) in rest.char_indices() {
        if ch.is_ascii_digit() {
            end = idx + ch.len_utf8();
        } else if ch == '.' && !saw_dot {
            saw_dot = true;
            end = idx + 1;
        } else {
            break;
        }
    }
    let num: f64 = rest[..end].parse().ok()?;
    let unit = &rest[end..];
    let mult = if unit.starts_with('亿') || unit.starts_with('億') {
        100_000_000.0
    } else if unit.starts_with('万') || unit.starts_with('萬') {
        10_000.0
    } else if unit.starts_with('B') || unit.starts_with('b') {
        1_000_000_000.0
    } else if unit.starts_with('M') || unit.starts_with('m') {
        1_000_000.0
    } else if unit.starts_with('K') || unit.starts_with('k') {
        1_000.0
    } else {
        1.0
    };
    Some((num * mult).max(0.0) as u64)
}

/// Normalize a YouTube Music playlist ID by stripping any leading `"VL"` prefix
/// (which is only a browse endpoint wrapper, e.g. `VLPL...` -> `PL...`, `VLLM` -> `LM`).
pub fn strip_vl(id: &str) -> &str {
    id.strip_prefix("VL").unwrap_or(id)
}

/// Build the `browseId` for a playlist (`LM` -> `VLLM`, `PL...` -> `VLPL...`).
pub fn playlist_browse_id(id: &str) -> String {
    if id.starts_with("VL") {
        id.to_string()
    } else {
        format!("VL{id}")
    }
}

fn browse_page_type(ep: &Value) -> Option<&str> {
    ep["browseEndpoint"]["browseEndpointContextSupportedConfigs"]
        ["browseEndpointContextMusicConfig"]["pageType"]
        .as_str()
}

fn browse_id(ep: &Value) -> Option<&str> {
    ep["browseEndpoint"]["browseId"]
        .as_str()
        .filter(|s| !s.is_empty())
}

fn watch_video_id(ep: &Value) -> Option<&str> {
    ep["watchEndpoint"]["videoId"]
        .as_str()
        .filter(|s| !s.is_empty())
}

fn is_separator(text: &str) -> bool {
    let t = text.trim();
    t.is_empty() || matches!(t, "•" | "·" | "&" | "," | "、" | "/" | "-")
}

fn is_noise_label(text: &str) -> bool {
    let t = text.trim();
    let lower = t.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "song"
            | "video"
            | "album"
            | "single"
            | "ep"
            | "playlist"
            | "artist"
            | "podcast"
            | "episode"
            | "歌曲"
            | "视频"
            | "专辑"
            | "单曲"
            | "播放列表"
            | "歌单"
            | "音乐人"
            | "艺人"
            | "歌手"
    ) || lower.contains("play")
        || lower.contains("view")
        || lower.contains("播放")
        || lower.contains("次观看")
        || lower.contains("次收听")
        || lower.contains("首歌曲")
        || lower.contains("songs")
        || lower.contains("tracks")
}

/// Recursively collect every object value stored under key `target_key`.
pub fn collect_by_key<'a>(v: &'a Value, target_key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(map) => {
            if let Some(found) = map.get(target_key) {
                out.push(found);
            }
            for val in map.values() {
                collect_by_key(val, target_key, out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_by_key(item, target_key, out);
            }
        }
        _ => {}
    }
}

pub fn find_first_by_key<'a>(v: &'a Value, target_key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(map) => {
            if let Some(found) = map.get(target_key) {
                return Some(found);
            }
            for val in map.values() {
                if let Some(found) = find_first_by_key(val, target_key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for item in arr {
                if let Some(found) = find_first_by_key(item, target_key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

// --------------------------------------------------------------- tracks

pub fn parse_track_from_list_item(
    item: &Value,
    fallback_album: Option<&Album>,
    fallback_artists: Option<&[Artist]>,
) -> Option<Track> {
    let flex = item["flexColumns"].as_array()?;
    if flex.is_empty() {
        return None;
    }

    let col0_runs = flex[0]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"].as_array();
    let title = runs_text(&flex[0]["musicResponsiveListItemFlexColumnRenderer"]["text"]);
    if title.trim().is_empty() {
        return None;
    }

    let video_id = item["playlistItemData"]["videoId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            watch_video_id(
                &item["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]
                    ["musicPlayButtonRenderer"]["playNavigationEndpoint"],
            )
        })
        .or_else(|| {
            col0_runs.and_then(|runs| {
                runs.iter()
                    .find_map(|r| watch_video_id(&r["navigationEndpoint"]))
            })
        })
        .or_else(|| watch_video_id(&item["navigationEndpoint"]))?;

    let mut artists: Vec<Artist> = Vec::new();
    let mut album: Option<Album> = None;
    let mut duration_ms: u64 = 0;
    let mut plain_artist_candidates: Vec<String> = Vec::new();

    for col in flex.iter().skip(1) {
        let Some(runs) =
            col["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"].as_array()
        else {
            continue;
        };
        for run in runs {
            let text = run["text"].as_str().unwrap_or("").trim();
            if is_separator(text) {
                continue;
            }
            let ep = &run["navigationEndpoint"];
            let pt = browse_page_type(ep);
            let bid = browse_id(ep);

            if pt == Some("MUSIC_PAGE_TYPE_ARTIST")
                || pt == Some("MUSIC_PAGE_TYPE_USER_CHANNEL")
                || bid.is_some_and(|id| id.starts_with("UC"))
            {
                artists.push(Artist {
                    id: bid.unwrap_or_default().to_string(),
                    name: text.to_string(),
                });
            } else if pt == Some("MUSIC_PAGE_TYPE_ALBUM")
                || bid.is_some_and(|id| id.starts_with("MPRE"))
            {
                if album.is_none() {
                    album = Some(Album {
                        id: bid.unwrap_or_default().to_string(),
                        name: text.to_string(),
                        cover_url: None,
                    });
                }
            } else if let Some(ms) = parse_duration_ms(text) {
                duration_ms = ms;
            } else if !is_noise_label(text) && text.parse::<u64>().is_err() {
                plain_artist_candidates.push(text.to_string());
            }
        }
    }

    // Duration is often in `fixedColumns[0]`.
    if duration_ms == 0
        && let Some(fixed) = item["fixedColumns"].as_array()
    {
        for col in fixed {
            let text = runs_text(&col["musicResponsiveListItemFixedColumnRenderer"]["text"]);
            if let Some(ms) = parse_duration_ms(&text) {
                duration_ms = ms;
                break;
            }
        }
    }

    if artists.is_empty() {
        if let Some(fb) = fallback_artists
            && !fb.is_empty()
        {
            artists = fb.to_vec();
        } else if let Some(first) = plain_artist_candidates.first() {
            artists.push(Artist {
                id: String::new(),
                name: first.clone(),
            });
        }
    }

    let cover = best_thumbnail(item).or_else(|| fallback_album.and_then(|a| a.cover_url.clone()));
    let album = match album {
        Some(mut a) => {
            if a.cover_url.is_none() {
                a.cover_url = cover;
            }
            a
        }
        None => match fallback_album {
            Some(fb) => Album {
                id: fb.id.clone(),
                name: fb.name.clone(),
                cover_url: cover.or_else(|| fb.cover_url.clone()),
            },
            None => Album {
                id: String::new(),
                name: String::new(),
                cover_url: cover,
            },
        },
    };

    Some(Track {
        key: TrackKey {
            provider: ProviderId::YouTubeMusic,
            id: video_id.to_string(),
        },
        name: title.trim().to_string(),
        alias: None,
        artists,
        album,
        duration_ms,
        vip: false,
    })
}

pub fn parse_track_from_two_row(item: &Value) -> Option<Track> {
    let ep = &item["navigationEndpoint"];
    let video_id = watch_video_id(ep).or_else(|| {
        watch_video_id(
            &item["thumbnailOverlay"]["musicItemThumbnailOverlayRenderer"]["content"]
                ["musicPlayButtonRenderer"]["playNavigationEndpoint"],
        )
    })?;
    let title = runs_text(&item["title"]);
    if title.trim().is_empty() {
        return None;
    }

    let mut artists = Vec::new();
    let mut plain = Vec::new();
    if let Some(runs) = item["subtitle"]["runs"].as_array() {
        for run in runs {
            let text = run["text"].as_str().unwrap_or("").trim();
            if is_separator(text) || is_noise_label(text) {
                continue;
            }
            let r_ep = &run["navigationEndpoint"];
            let pt = browse_page_type(r_ep);
            let bid = browse_id(r_ep);
            if pt == Some("MUSIC_PAGE_TYPE_ARTIST") || bid.is_some_and(|id| id.starts_with("UC")) {
                artists.push(Artist {
                    id: bid.unwrap_or_default().to_string(),
                    name: text.to_string(),
                });
            } else {
                plain.push(text.to_string());
            }
        }
    }
    if artists.is_empty()
        && let Some(first) = plain.first()
    {
        artists.push(Artist {
            id: String::new(),
            name: first.clone(),
        });
    }

    Some(Track {
        key: TrackKey {
            provider: ProviderId::YouTubeMusic,
            id: video_id.to_string(),
        },
        name: title.trim().to_string(),
        alias: None,
        artists,
        album: Album {
            id: String::new(),
            name: String::new(),
            cover_url: best_thumbnail(item),
        },
        duration_ms: 0,
        vip: false,
    })
}

// --------------------------------------------------------------- summaries

pub fn parse_playlist_from_two_row(item: &Value) -> Option<PlaylistSummary> {
    let ep = &item["navigationEndpoint"];
    let raw_id = browse_id(ep).or_else(|| {
        item["thumbnailOverlay"]["musicItemThumbnailOverlayRenderer"]["content"]
            ["musicPlayButtonRenderer"]["playNavigationEndpoint"]["watchPlaylistEndpoint"]
            ["playlistId"]
            .as_str()
    })?;
    let pt = browse_page_type(ep);
    let is_playlist = pt == Some("MUSIC_PAGE_TYPE_PLAYLIST")
        || raw_id.starts_with("VL")
        || raw_id.starts_with("PL")
        || raw_id.starts_with("RDCLAK")
        || raw_id.starts_with("RDTMAK")
        || raw_id == "LM";
    if !is_playlist {
        return None;
    }

    let id = strip_vl(raw_id).to_string();
    let name = runs_text(&item["title"]).trim().to_string();
    if name.is_empty() {
        return None;
    }

    let subtitle = runs_text(&item["subtitle"]);
    let track_count = parse_subtitle_track_count(&subtitle).unwrap_or(0);
    let creator_name = extract_creator_from_subtitle(&item["subtitle"]);
    let creator = creator_name.map(|nick| UserProfile {
        id: String::new(),
        nickname: nick,
        avatar_url: None,
    });

    Some(PlaylistSummary {
        is_liked: id == "LM",
        id,
        name,
        cover_url: best_thumbnail(item),
        play_count: 0,
        track_count,
        creator,
    })
}

pub fn parse_playlist_from_list_item(item: &Value) -> Option<PlaylistSummary> {
    let ep = &item["navigationEndpoint"];
    let raw_id = browse_id(ep)?;
    let pt = browse_page_type(ep);
    if pt != Some("MUSIC_PAGE_TYPE_PLAYLIST")
        && !raw_id.starts_with("VL")
        && !raw_id.starts_with("PL")
        && !raw_id.starts_with("RDCLAK")
        && raw_id != "LM"
    {
        return None;
    }
    let flex = item["flexColumns"].as_array()?;
    let name = runs_text(&flex.first()?["musicResponsiveListItemFlexColumnRenderer"]["text"])
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let subtitle = flex
        .get(1)
        .map(|c| runs_text(&c["musicResponsiveListItemFlexColumnRenderer"]["text"]))
        .unwrap_or_default();
    let track_count = parse_subtitle_track_count(&subtitle).unwrap_or(0);
    let creator = flex
        .get(1)
        .and_then(|c| {
            extract_creator_from_subtitle(&c["musicResponsiveListItemFlexColumnRenderer"]["text"])
        })
        .map(|nick| UserProfile {
            id: String::new(),
            nickname: nick,
            avatar_url: None,
        });
    let id = strip_vl(raw_id).to_string();
    Some(PlaylistSummary {
        is_liked: id == "LM",
        id,
        name,
        cover_url: best_thumbnail(item),
        play_count: 0,
        track_count,
        creator,
    })
}

pub fn parse_album_from_two_row(item: &Value) -> Option<AlbumSummary> {
    let ep = &item["navigationEndpoint"];
    let id = browse_id(ep)?;
    let pt = browse_page_type(ep);
    if pt != Some("MUSIC_PAGE_TYPE_ALBUM") && !id.starts_with("MPRE") {
        return None;
    }
    let name = runs_text(&item["title"]).trim().to_string();
    if name.is_empty() {
        return None;
    }
    let artist_name = extract_artist_from_subtitle(&item["subtitle"]);
    Some(AlbumSummary {
        id: id.to_string(),
        name,
        cover_url: best_thumbnail(item),
        artist_name,
        track_count: 0,
    })
}

pub fn parse_album_from_list_item(item: &Value) -> Option<AlbumSummary> {
    let ep = &item["navigationEndpoint"];
    let id = browse_id(ep)?;
    let pt = browse_page_type(ep);
    if pt != Some("MUSIC_PAGE_TYPE_ALBUM") && !id.starts_with("MPRE") {
        return None;
    }
    let flex = item["flexColumns"].as_array()?;
    let name = runs_text(&flex.first()?["musicResponsiveListItemFlexColumnRenderer"]["text"])
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let artist_name = flex
        .get(1)
        .map(|c| {
            extract_artist_from_subtitle(&c["musicResponsiveListItemFlexColumnRenderer"]["text"])
        })
        .unwrap_or_default();
    Some(AlbumSummary {
        id: id.to_string(),
        name,
        cover_url: best_thumbnail(item),
        artist_name,
        track_count: 0,
    })
}

pub fn parse_artist_from_list_item(item: &Value) -> Option<ArtistSummary> {
    let ep = &item["navigationEndpoint"];
    let id = browse_id(ep)?;
    let pt = browse_page_type(ep);
    if pt != Some("MUSIC_PAGE_TYPE_ARTIST")
        && pt != Some("MUSIC_PAGE_TYPE_USER_CHANNEL")
        && !id.starts_with("UC")
    {
        return None;
    }
    let flex = item["flexColumns"].as_array()?;
    let name = runs_text(&flex.first()?["musicResponsiveListItemFlexColumnRenderer"]["text"])
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let desc = flex
        .get(1)
        .map(|c| runs_text(&c["musicResponsiveListItemFlexColumnRenderer"]["text"]))
        .filter(|s| !s.trim().is_empty());
    Some(ArtistSummary {
        id: id.to_string(),
        name,
        avatar_url: best_thumbnail(item),
        album_count: 0,
        description: desc,
    })
}

pub fn parse_artist_from_two_row(item: &Value) -> Option<ArtistSummary> {
    let ep = &item["navigationEndpoint"];
    let id = browse_id(ep)?;
    let pt = browse_page_type(ep);
    if pt != Some("MUSIC_PAGE_TYPE_ARTIST")
        && pt != Some("MUSIC_PAGE_TYPE_USER_CHANNEL")
        && !id.starts_with("UC")
    {
        return None;
    }
    let name = runs_text(&item["title"]).trim().to_string();
    if name.is_empty() {
        return None;
    }
    let desc = Some(runs_text(&item["subtitle"])).filter(|s| !s.trim().is_empty());
    Some(ArtistSummary {
        id: id.to_string(),
        name,
        avatar_url: best_thumbnail(item),
        album_count: 0,
        description: desc,
    })
}

fn parse_subtitle_track_count(subtitle: &str) -> Option<u64> {
    for part in subtitle.split(['•', '·']) {
        let lower = part.to_ascii_lowercase();
        if (lower.contains("首") || lower.contains("song") || lower.contains("track"))
            && let Some(n) = parse_count(part)
        {
            return Some(n);
        }
    }
    None
}

fn extract_creator_from_subtitle(subtitle: &Value) -> Option<String> {
    let runs = subtitle["runs"].as_array()?;
    for r in runs {
        let t = r["text"].as_str().unwrap_or("").trim();
        if is_separator(t) || is_noise_label(t) || t.parse::<u64>().is_ok() {
            continue;
        }
        return Some(t.to_string());
    }
    None
}

fn extract_artist_from_subtitle(subtitle: &Value) -> String {
    let Some(runs) = subtitle["runs"].as_array() else {
        return String::new();
    };
    let mut linked = Vec::new();
    let mut fallback = Vec::new();
    for r in runs {
        let t = r["text"].as_str().unwrap_or("").trim();
        if is_separator(t) || is_noise_label(t) {
            continue;
        }
        let ep = &r["navigationEndpoint"];
        if browse_page_type(ep) == Some("MUSIC_PAGE_TYPE_ARTIST")
            || browse_id(ep).is_some_and(|id| id.starts_with("UC"))
        {
            linked.push(t.to_string());
        } else if t.len() != 4 || t.parse::<u32>().is_err() {
            // Skip 4-digit release years like "2024".
            fallback.push(t.to_string());
        }
    }
    if !linked.is_empty() {
        linked.join(" / ")
    } else {
        fallback.first().cloned().unwrap_or_default()
    }
}

// --------------------------------------------------------------- home & daily

/// Parse shelves from one `FEmusic_home` (or continuation / `FEmusic_explore`)
/// response without inserting a `DailyHero`.
pub fn parse_home_shelves(v: &Value) -> (Vec<HomeSection>, Vec<Track>) {
    let mut sections = Vec::new();
    let mut quick_picks = Vec::new();

    let mut shelves = Vec::new();
    collect_by_key(v, "musicCarouselShelfRenderer", &mut shelves);

    for shelf in shelves {
        let title = runs_text(&shelf["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"])
            .trim()
            .to_string();
        let Some(contents) = shelf["contents"].as_array() else {
            continue;
        };

        let mut playlists = Vec::new();
        for c in contents {
            if let Some(two_row) = c.get("musicTwoRowItemRenderer") {
                if let Some(pl) = parse_playlist_from_two_row(two_row) {
                    playlists.push(pl);
                } else if let Some(t) = parse_track_from_two_row(two_row) {
                    quick_picks.push(t);
                }
            } else if let Some(list_item) = c.get("musicResponsiveListItemRenderer")
                && let Some(t) = parse_track_from_list_item(list_item, None, None)
            {
                quick_picks.push(t);
            }
        }

        if !playlists.is_empty() {
            sections.push(HomeSection::PlaylistGrid {
                title: if title.is_empty() {
                    t!("fallback.recommended_playlists").into_owned()
                } else {
                    title
                },
                items: playlists,
            });
        }
    }

    (sections, quick_picks)
}

// --------------------------------------------------------------- playlist

pub fn parse_playlist(id: &str, v: &Value) -> Option<(Playlist, Option<String>)> {
    let header = find_first_by_key(v, "musicResponsiveHeaderRenderer")
        .or_else(|| find_first_by_key(v, "musicDetailHeaderRenderer"))
        .or_else(|| find_first_by_key(v, "musicEditablePlaylistDetailHeaderRenderer"));

    let header = header
        .and_then(|h| {
            h.get("header")
                .and_then(|inner| {
                    inner
                        .get("musicResponsiveHeaderRenderer")
                        .or_else(|| inner.get("musicDetailHeaderRenderer"))
                })
                .or(Some(h))
        })
        .unwrap_or(&Value::Null);

    let clean_id = strip_vl(id).to_string();
    let title = runs_text(&header["title"]).trim().to_string();
    let name = if title.is_empty() {
        if clean_id == "LM" {
            t!("fallback.liked_music").into_owned()
        } else {
            t!("fallback.ytmusic_playlist").into_owned()
        }
    } else {
        title
    };

    let cover_url = best_thumbnail(header);
    let description = header
        .get("description")
        .and_then(|d| {
            d.get("musicDescriptionShelfRenderer")
                .map(|r| runs_text(&r["description"]))
                .or_else(|| Some(runs_text(d)))
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let creator = header
        .get("straplineTextOne")
        .or_else(|| header.get("subtitle"))
        .and_then(extract_creator_from_subtitle)
        .map(|nick| UserProfile {
            id: String::new(),
            nickname: nick,
            avatar_url: None,
        });

    let mut items = Vec::new();
    collect_by_key(v, "musicResponsiveListItemRenderer", &mut items);
    let tracks: Vec<Track> = items
        .iter()
        .filter_map(|it| parse_track_from_list_item(it, None, None))
        .collect();

    let second_sub = runs_text(&header["secondSubtitle"]);
    let track_count = parse_subtitle_track_count(&second_sub)
        .unwrap_or(tracks.len() as u64)
        .max(tracks.len() as u64);

    let continuation = find_continuation_token(v);

    Some((
        Playlist {
            summary: PlaylistSummary {
                is_liked: clean_id == "LM",
                id: clean_id,
                name,
                cover_url,
                play_count: 0,
                track_count,
                creator,
            },
            description,
            tracks,
        },
        continuation,
    ))
}

pub fn parse_playlist_continuation(v: &Value) -> (Vec<Track>, Option<String>) {
    let mut items = Vec::new();
    collect_by_key(v, "musicResponsiveListItemRenderer", &mut items);
    let tracks: Vec<Track> = items
        .iter()
        .filter_map(|it| parse_track_from_list_item(it, None, None))
        .collect();
    let next = find_continuation_token(v);
    (tracks, next)
}

pub fn find_continuation_token(v: &Value) -> Option<String> {
    let mut tokens = Vec::new();
    collect_by_key(v, "continuationCommand", &mut tokens);
    for cmd in tokens {
        if let Some(tok) = cmd["token"].as_str().filter(|s| !s.is_empty()) {
            return Some(tok.to_string());
        }
    }
    let mut next_data = Vec::new();
    collect_by_key(v, "nextContinuationData", &mut next_data);
    for nd in next_data {
        if let Some(tok) = nd["continuation"].as_str().filter(|s| !s.is_empty()) {
            return Some(tok.to_string());
        }
    }
    None
}

// --------------------------------------------------------------- album

pub struct ParsedAlbum {
    pub summary: AlbumSummary,
    pub tracks: Vec<Track>,
    /// `OLAK5uy_...` audio playlist id used by YouTube Music to save/unsave an album.
    pub audio_playlist_id: Option<String>,
}

pub fn parse_album(id: &str, v: &Value) -> Option<ParsedAlbum> {
    let header = find_first_by_key(v, "musicResponsiveHeaderRenderer")
        .or_else(|| find_first_by_key(v, "musicDetailHeaderRenderer"))?;

    let name = runs_text(&header["title"]).trim().to_string();
    if name.is_empty() {
        return None;
    }
    let cover_url = best_thumbnail(header);

    let mut header_artists: Vec<Artist> = Vec::new();
    if let Some(runs) = header["straplineTextOne"]["runs"]
        .as_array()
        .or_else(|| header["subtitle"]["runs"].as_array())
    {
        for r in runs {
            let text = r["text"].as_str().unwrap_or("").trim();
            if is_separator(text) || is_noise_label(text) {
                continue;
            }
            let ep = &r["navigationEndpoint"];
            let bid = browse_id(ep);
            if browse_page_type(ep) == Some("MUSIC_PAGE_TYPE_ARTIST")
                || bid.is_some_and(|b| b.starts_with("UC"))
            {
                header_artists.push(Artist {
                    id: bid.unwrap_or_default().to_string(),
                    name: text.to_string(),
                });
            }
        }
    }
    let artist_name = if !header_artists.is_empty() {
        header_artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(" / ")
    } else {
        let s = runs_text(&header["straplineTextOne"]);
        if !s.trim().is_empty() {
            s.trim().to_string()
        } else {
            extract_artist_from_subtitle(&header["subtitle"])
        }
    };

    let fallback_album = Album {
        id: id.to_string(),
        name: name.clone(),
        cover_url: cover_url.clone(),
    };

    let mut items = Vec::new();
    collect_by_key(v, "musicResponsiveListItemRenderer", &mut items);
    let tracks: Vec<Track> = items
        .iter()
        .filter_map(|it| {
            parse_track_from_list_item(
                it,
                Some(&fallback_album),
                (!header_artists.is_empty()).then_some(header_artists.as_slice()),
            )
        })
        .collect();

    // Locate `OLAK5uy_...` playlistId for saving/unsaving this album.
    let mut playlist_ids = Vec::new();
    collect_by_key(v, "playlistId", &mut playlist_ids);
    let audio_playlist_id = playlist_ids
        .into_iter()
        .filter_map(|val| val.as_str())
        .find(|s| s.starts_with("OLAK"))
        .map(str::to_string);

    Some(ParsedAlbum {
        summary: AlbumSummary {
            id: id.to_string(),
            name,
            cover_url,
            artist_name,
            track_count: tracks.len() as u64,
        },
        tracks,
        audio_playlist_id,
    })
}

// --------------------------------------------------------------- artist

pub struct ParsedArtist {
    pub summary: ArtistSummary,
    pub hot_tracks: Vec<Track>,
    pub albums: Vec<AlbumSummary>,
    pub all_albums_browse: Option<(String, Option<String>)>,
}

pub fn parse_artist(id: &str, v: &Value) -> Option<ParsedArtist> {
    let header = find_first_by_key(v, "musicImmersiveHeaderRenderer")
        .or_else(|| find_first_by_key(v, "musicVisualHeaderRenderer"))
        .or_else(|| find_first_by_key(v, "musicHeaderRenderer"))?;

    let name = runs_text(&header["title"]).trim().to_string();
    if name.is_empty() {
        return None;
    }
    let avatar_url = best_thumbnail(header);
    let description = header
        .get("description")
        .map(runs_text)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let fallback_artist = [Artist {
        id: id.to_string(),
        name: name.clone(),
    }];

    // Hot songs from `musicShelfRenderer`.
    let mut hot_tracks = Vec::new();
    let mut list_shelves = Vec::new();
    collect_by_key(v, "musicShelfRenderer", &mut list_shelves);
    for shelf in list_shelves {
        if let Some(contents) = shelf["contents"].as_array() {
            for c in contents {
                if let Some(item) = c.get("musicResponsiveListItemRenderer")
                    && let Some(t) = parse_track_from_list_item(item, None, Some(&fallback_artist))
                {
                    hot_tracks.push(t);
                }
            }
        }
    }

    // Albums & Singles from `musicCarouselShelfRenderer`.
    let mut albums = Vec::new();
    let mut all_albums_browse = None;
    let mut carousels = Vec::new();
    collect_by_key(v, "musicCarouselShelfRenderer", &mut carousels);
    for shelf in carousels {
        let hdr = &shelf["header"]["musicCarouselShelfBasicHeaderRenderer"];
        let title = runs_text(&hdr["title"]);
        if let Some(contents) = shelf["contents"].as_array() {
            let mut found_in_shelf = false;
            for c in contents {
                if let Some(two_row) = c.get("musicTwoRowItemRenderer")
                    && let Some(mut al) = parse_album_from_two_row(two_row)
                {
                    if al.artist_name.is_empty() {
                        al.artist_name = name.clone();
                    }
                    albums.push(al);
                    found_in_shelf = true;
                }
            }
            if found_in_shelf && all_albums_browse.is_none() {
                let more_ep = &hdr["moreContentButton"]["buttonRenderer"]["navigationEndpoint"]["browseEndpoint"];
                if let Some(bid) = more_ep["browseId"].as_str().filter(|s| !s.is_empty()) {
                    let params = more_ep["params"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if title.contains("专辑") || title.to_ascii_lowercase().contains("album") {
                        all_albums_browse = Some((bid.to_string(), params));
                    }
                }
            }
        }
    }

    Some(ParsedArtist {
        summary: ArtistSummary {
            id: id.to_string(),
            name,
            avatar_url,
            album_count: albums.len() as u64,
            description,
        },
        hot_tracks,
        albums,
        all_albums_browse,
    })
}

pub fn parse_albums_page(v: &Value, default_artist: &str) -> Vec<AlbumSummary> {
    let mut out = Vec::new();
    let mut two_rows = Vec::new();
    collect_by_key(v, "musicTwoRowItemRenderer", &mut two_rows);
    for item in two_rows {
        if let Some(mut al) = parse_album_from_two_row(item) {
            if al.artist_name.is_empty() && !default_artist.is_empty() {
                al.artist_name = default_artist.to_string();
            }
            out.push(al);
        }
    }
    if out.is_empty() {
        let mut list_items = Vec::new();
        collect_by_key(v, "musicResponsiveListItemRenderer", &mut list_items);
        for item in list_items {
            if let Some(mut al) = parse_album_from_list_item(item) {
                if al.artist_name.is_empty() && !default_artist.is_empty() {
                    al.artist_name = default_artist.to_string();
                }
                out.push(al);
            }
        }
    }
    out
}

// --------------------------------------------------------------- account & library

pub fn parse_account_profile(v: &Value) -> Option<UserProfile> {
    let hdr = find_first_by_key(v, "activeAccountHeaderRenderer")?;
    let nickname = runs_text(&hdr["accountName"]).trim().to_string();
    if nickname.is_empty() {
        return None;
    }
    let handle = runs_text(&hdr["channelHandle"]).trim().to_string();
    let id = if !handle.is_empty() {
        handle
    } else {
        nickname.clone()
    };
    let avatar_url = best_thumbnail(&hdr["accountPhoto"]);
    Some(UserProfile {
        id,
        nickname,
        avatar_url,
    })
}

pub fn parse_library_playlists(v: &Value, user: Option<&UserProfile>) -> Vec<PlaylistSummary> {
    let mut out = Vec::new();
    let mut two_rows = Vec::new();
    collect_by_key(v, "musicTwoRowItemRenderer", &mut two_rows);
    for item in two_rows {
        let Some(mut pl) = parse_playlist_from_two_row(item) else {
            continue;
        };
        // Skip pseudo "Episodes for Later" (`SE`).
        if pl.id == "SE" {
            continue;
        }
        // Check if this playlist belongs to the logged-in user (so Mono's
        // sidebar puts it under "创建的歌单" instead of "收藏的歌单").
        if let Some(u) = user {
            let sub = runs_text(&item["subtitle"]);
            let owns_by_menu = has_delete_playlist_action(item);
            let owns_by_name = pl
                .creator
                .as_ref()
                .is_some_and(|c| c.nickname.eq_ignore_ascii_case(&u.nickname))
                || sub.contains(&u.nickname);
            if pl.is_liked || owns_by_menu || owns_by_name {
                pl.creator = Some(u.clone());
            }
        }
        out.push(pl);
    }
    // Ensure "赞过的音乐 (LM)" is present at the front when logged in.
    if !out.iter().any(|p| p.is_liked) {
        out.insert(
            0,
            PlaylistSummary {
                id: "LM".into(),
                name: t!("fallback.liked_music").into_owned(),
                cover_url: None,
                play_count: 0,
                track_count: 0,
                creator: user.cloned(),
                is_liked: true,
            },
        );
    }
    out
}

fn has_delete_playlist_action(item: &Value) -> bool {
    let mut menus = Vec::new();
    collect_by_key(item, "deletePlaylistEndpoint", &mut menus);
    if !menus.is_empty() {
        return true;
    }
    let mut icons = Vec::new();
    collect_by_key(item, "iconType", &mut icons);
    icons
        .iter()
        .any(|v| v.as_str() == Some("DELETE") || v.as_str() == Some("EDIT"))
}

pub fn parse_library_artists(v: &Value) -> Vec<ArtistSummary> {
    let mut out = Vec::new();
    let mut list_items = Vec::new();
    collect_by_key(v, "musicResponsiveListItemRenderer", &mut list_items);
    for item in list_items {
        if let Some(a) = parse_artist_from_list_item(item) {
            out.push(a);
        }
    }
    if out.is_empty() {
        let mut two_rows = Vec::new();
        collect_by_key(v, "musicTwoRowItemRenderer", &mut two_rows);
        for item in two_rows {
            if let Some(a) = parse_artist_from_two_row(item) {
                out.push(a);
            }
        }
    }
    out
}

// --------------------------------------------------------------- comments (YouTube WEB)

/// Convert a localized relative time string (e.g. `"1年前"`, `"3个月前"`,
/// `"2 days ago (edited)"`) into an approximate unix timestamp in milliseconds.
pub fn parse_relative_time_ms(text: &str) -> Option<u64> {
    parse_relative_time_ms_from(text, mono_core::now_ms())
}

fn parse_relative_time_ms_from(text: &str, now_ms: u64) -> Option<u64> {
    let cleaned = text.trim().replace(['（', '('], " ").to_ascii_lowercase();
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.contains("刚刚") || cleaned.contains("just now") {
        return Some(now_ms);
    }
    // Extract the leading integer count (default 1 for phrasing like "a day ago").
    let n: u64 = cleaned
        .split(|c: char| !c.is_ascii_digit())
        .find(|s| !s.is_empty())
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    let unit_secs: u64 = if cleaned.contains("秒") || cleaned.contains("sec") {
        1
    } else if cleaned.contains("分钟") || cleaned.contains("分") || cleaned.contains("min") {
        60
    } else if cleaned.contains("小时") || cleaned.contains("小時") || cleaned.contains("hour") {
        3_600
    } else if cleaned.contains("天") || cleaned.contains("日") || cleaned.contains("day") {
        86_400
    } else if cleaned.contains("周") || cleaned.contains("週") || cleaned.contains("week") {
        7 * 86_400
    } else if cleaned.contains("个月") || cleaned.contains("個月") || cleaned.contains("month")
    {
        30 * 86_400
    } else if cleaned.contains("年") || cleaned.contains("year") {
        365 * 86_400
    } else {
        return None;
    };

    let delta_ms = n.saturating_mul(unit_secs).saturating_mul(1000);
    Some(now_ms.saturating_sub(delta_ms).max(1))
}

#[derive(Debug, Default)]
pub struct CommentsInit {
    pub total: u64,
    pub hot_token: Option<String>,
    pub latest_token: Option<String>,
}

pub fn find_comments_init(next_resp: &Value) -> CommentsInit {
    let mut out = CommentsInit::default();
    let Some(panels) = next_resp["engagementPanels"].as_array() else {
        return out;
    };
    for panel in panels {
        let r = &panel["engagementPanelSectionListRenderer"];
        if r["panelIdentifier"].as_str() != Some("engagement-panel-comments-section") {
            continue;
        }
        let header = &r["header"]["engagementPanelTitleHeaderRenderer"];
        let count_text = runs_text(&header["contextualInfo"]);
        if let Some(n) = parse_count(&count_text) {
            out.total = n;
        }
        if let Some(items) = header["menu"]["sortFilterSubMenuRenderer"]["subMenuItems"].as_array()
        {
            for (idx, item) in items.iter().enumerate() {
                let tok = item["serviceEndpoint"]["continuationCommand"]["token"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let title = item["title"].as_str().unwrap_or("");
                if title.contains("最新") || title.to_ascii_lowercase().contains("newest") {
                    out.latest_token = tok;
                } else if idx == 0
                    || title.contains("热门")
                    || title.contains("熱門")
                    || title.to_ascii_lowercase().contains("top")
                {
                    out.hot_token = tok;
                }
            }
        }
        if out.hot_token.is_none() {
            out.hot_token = find_continuation_token(r);
        }
        break;
    }
    out
}

/// Signed-in comment actions: `performCommentActionEndpoint.action` blobs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommentActions {
    pub like: Option<String>,
    pub unlike: Option<String>,
}

fn action_of(cmd: &Value) -> Option<String> {
    cmd["innertubeCommand"]["performCommentActionEndpoint"]["action"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Per-comment liked state and like / unlike actions, from the entity
/// mutations of a signed-in `WEB` comments response:
/// `commentViewModel {commentKey, toolbarSurfaceKey, toolbarStateKey}` links a
/// `commentEntityPayload` to its `engagementToolbarStateEntityPayload`
/// (`likeState`) and `engagementToolbarSurfaceEntityPayload` (commands).
pub fn comment_states(v: &Value) -> HashMap<String, (bool, CommentActions)> {
    let mut states: HashMap<&str, bool> = HashMap::new();
    let mut surfaces: HashMap<&str, CommentActions> = HashMap::new();
    let mut found = Vec::new();
    collect_by_key(v, "engagementToolbarStateEntityPayload", &mut found);
    for p in found.drain(..) {
        if let Some(key) = p["key"].as_str() {
            states.insert(
                key,
                p["likeState"].as_str() == Some("TOOLBAR_LIKE_STATE_LIKED"),
            );
        }
    }
    collect_by_key(v, "engagementToolbarSurfaceEntityPayload", &mut found);
    for p in found.drain(..) {
        if let Some(key) = p["key"].as_str() {
            surfaces.insert(
                key,
                CommentActions {
                    like: action_of(&p["likeCommand"]),
                    unlike: action_of(&p["unlikeCommand"]),
                },
            );
        }
    }
    // commentKey -> (toolbarSurfaceKey, toolbarStateKey)
    let mut views: HashMap<&str, (&str, &str)> = HashMap::new();
    collect_by_key(v, "commentViewModel", &mut found);
    for vm in found.drain(..) {
        // `commentThreadRenderer.commentViewModel.commentViewModel` nests once.
        let vm = if vm["commentKey"].is_string() {
            vm
        } else {
            &vm["commentViewModel"]
        };
        if let Some(ck) = vm["commentKey"].as_str() {
            views.insert(
                ck,
                (
                    vm["toolbarSurfaceKey"].as_str().unwrap_or(""),
                    vm["toolbarStateKey"].as_str().unwrap_or(""),
                ),
            );
        }
    }
    let mut out = HashMap::new();
    collect_by_key(v, "commentEntityPayload", &mut found);
    for p in found {
        let Some(id) = p["properties"]["commentId"].as_str() else {
            continue;
        };
        let key = p["key"].as_str().unwrap_or("");
        let (surface_key, vm_state_key) = views.get(key).copied().unwrap_or(("", ""));
        let state_key = p["properties"]["toolbarStateKey"]
            .as_str()
            .unwrap_or(vm_state_key);
        let liked = states.get(state_key).copied().unwrap_or(false);
        let actions = surfaces.get(surface_key).cloned().unwrap_or_default();
        out.insert(id.to_string(), (liked, actions));
    }
    out
}

/// `createCommentParams` for posting a top-level comment (signed in only).
pub fn create_comment_params(v: &Value) -> Option<String> {
    let mut found = Vec::new();
    collect_by_key(v, "createCommentEndpoint", &mut found);
    found
        .into_iter()
        .find_map(|e| e["createCommentParams"].as_str().filter(|s| !s.is_empty()))
        .map(str::to_string)
}

pub fn parse_comments_page(v: &Value) -> (Vec<Comment>, u64, Option<String>) {
    let states = comment_states(v);
    let mut header_total = 0u64;
    if let Some(hdr) = find_first_by_key(v, "commentsHeaderRenderer") {
        let count_text = runs_text(&hdr["countText"]);
        if let Some(n) = parse_count(&count_text) {
            header_total = n;
        }
    }

    // 1. Modern YouTube payload: `commentEntityPayload` inside `frameworkUpdates`.
    let mut payloads = Vec::new();
    collect_by_key(v, "commentEntityPayload", &mut payloads);
    let mut comments = Vec::new();

    // Map `commentId` -> payload so we preserve order and deduplicate.
    let mut by_id: HashMap<String, Comment> = HashMap::new();
    let mut ordered_ids = Vec::new();
    for p in payloads {
        let props = &p["properties"];
        let id = props["commentId"].as_str().unwrap_or("").to_string();
        let content = props["content"]["content"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() || content.is_empty() {
            continue;
        }
        let author = &p["author"];
        let nickname = author["displayName"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| t!("fallback.youtube_user").into_owned())
            .trim_start_matches('@')
            .to_string();
        let uid = author["channelId"].as_str().unwrap_or("").to_string();
        let avatar_url = author["avatarThumbnailUrl"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(normalize_thumb_url);
        let liked = states.get(&id).is_some_and(|(l, _)| *l);
        let liked_count = p["toolbar"][if liked {
            "likeCountLiked"
        } else {
            "likeCountNotliked"
        }]
        .as_str()
        .and_then(parse_count)
        .unwrap_or(0);
        let published = props["publishedTime"].as_str().unwrap_or("");
        let time_ms = parse_relative_time_ms(published).unwrap_or(0);
        let location = if time_ms == 0 && !published.trim().is_empty() {
            Some(published.trim().to_string())
        } else {
            None
        };
        let c = Comment {
            id: id.clone(),
            user: UserProfile {
                id: uid,
                nickname,
                avatar_url,
            },
            content,
            time_ms,
            liked_count,
            liked,
            location,
            reply_to: None,
        };
        ordered_ids.push(id.clone());
        by_id.insert(id, c);
    }

    for id in ordered_ids {
        if let Some(c) = by_id.remove(&id) {
            comments.push(c);
        }
    }

    // 2. Legacy `commentRenderer` fallback.
    if comments.is_empty() {
        let mut renderers = Vec::new();
        collect_by_key(v, "commentRenderer", &mut renderers);
        for r in renderers {
            let id = r["commentId"].as_str().unwrap_or("").to_string();
            let content = runs_text(&r["contentText"]).trim().to_string();
            if id.is_empty() || content.is_empty() {
                continue;
            }
            let nickname = runs_text(&r["authorText"])
                .trim()
                .trim_start_matches('@')
                .to_string();
            let avatar_url = best_thumbnail(&r["authorThumbnail"]);
            let liked_count = runs_text(&r["voteCount"]).trim().to_string();
            let liked_count = parse_count(&liked_count).unwrap_or(0);
            let time_text = runs_text(&r["publishedTimeText"]);
            let time_ms = parse_relative_time_ms(&time_text).unwrap_or(0);
            let location = if time_ms == 0 && !time_text.trim().is_empty() {
                Some(time_text.trim().to_string())
            } else {
                None
            };
            comments.push(Comment {
                id,
                user: UserProfile {
                    id: r["authorEndpoint"]["browseEndpoint"]["browseId"]
                        .as_str()
                        .unwrap_or("")
                        .to_string(),
                    nickname,
                    avatar_url,
                },
                content,
                time_ms,
                liked_count,
                liked: false,
                location,
                reply_to: None,
            });
        }
    }

    // Extract ONLY the top-level next-page continuation token from the tail of
    // `onResponseReceivedEndpoints[].{reloadContinuationItemsCommand,appendContinuationItemsAction}.continuationItems`,
    // never from nested reply-thread `continuationItemRenderer`s.
    let next_token = find_top_level_comment_continuation(v);

    (comments, header_total, next_token)
}

fn find_top_level_comment_continuation(v: &Value) -> Option<String> {
    let endpoints = v["onResponseReceivedEndpoints"].as_array()?;
    for ep in endpoints {
        let items = ep["reloadContinuationItemsCommand"]["continuationItems"]
            .as_array()
            .or_else(|| ep["appendContinuationItemsAction"]["continuationItems"].as_array());
        let Some(items) = items else { continue };
        for item in items.iter().rev() {
            if let Some(tok) = item["continuationItemRenderer"]["continuationEndpoint"]
                ["continuationCommand"]["token"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                return Some(tok.to_string());
            }
        }
    }
    None
}

/// Extract playlist-backed chart cards from `FEmusic_charts`.
pub fn parse_charts(v: &Value) -> Vec<ChartSummary> {
    let mut cards = Vec::new();
    collect_by_key(v, "musicTwoRowItemRenderer", &mut cards);
    let mut out = Vec::new();
    for card in cards {
        let Some(raw_id) = browse_id(&card["navigationEndpoint"]) else {
            continue;
        };
        let id = strip_vl(raw_id);
        if !id.starts_with("PL") && !id.starts_with("OLAK") {
            continue;
        }
        let name = runs_text(&card["title"]).trim().to_string();
        if name.is_empty() || out.iter().any(|c: &ChartSummary| c.id == id) {
            continue;
        }
        let subtitle = runs_text(&card["subtitle"]).trim().to_string();
        out.push(ChartSummary {
            id: id.to_string(),
            name,
            cover_url: best_thumbnail(card),
            update_hint: (!subtitle.is_empty()).then_some(subtitle),
            play_count: 0,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn durations() {
        assert_eq!(parse_duration_ms("3:45"), Some(225_000));
        assert_eq!(parse_duration_ms("1:02:03"), Some(3_723_000));
        assert_eq!(parse_duration_ms("invalid"), None);
    }

    #[test]
    fn relative_time_parsing() {
        let now = 1_795_800_000_000u64;
        assert_eq!(parse_relative_time_ms_from("刚刚", now), Some(now));
        assert_eq!(
            parse_relative_time_ms_from("5分钟前", now),
            Some(now - 5 * 60 * 1000)
        );
        assert_eq!(
            parse_relative_time_ms_from("1年前", now),
            Some(now - 365 * 86_400 * 1000)
        );
        assert_eq!(
            parse_relative_time_ms_from("2 months ago (edited)", now),
            Some(now - 60 * 86_400 * 1000)
        );
    }

    #[test]
    fn counts_zh_and_en() {
        assert_eq!(parse_count("1.2万次播放"), Some(12_000));
        assert_eq!(parse_count("2.5亿次观看"), Some(250_000_000));
        assert_eq!(parse_count("340K"), Some(340_000));
        assert_eq!(parse_count("1,234 条评论"), Some(1_234));
    }

    #[test]
    fn google_thumb_normalization() {
        let u = "https://lh3.googleusercontent.com/abc123=w60-h60-l90-rj";
        assert_eq!(
            normalize_thumb_url(u),
            "https://lh3.googleusercontent.com/abc123=w544-h544-l90-rj"
        );
    }

    #[test]
    fn parse_list_track() {
        let item = json!({
            "playlistItemData": { "videoId": "dQw4w9WgXcQ" },
            "thumbnail": {
                "musicThumbnailRenderer": {
                    "thumbnail": {
                        "thumbnails": [{ "url": "https://lh3.googleusercontent.com/x=w120-h120-l90-rj", "width": 120, "height": 120 }]
                    }
                }
            },
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": { "runs": [{ "text": "晴天" }] }
                    }
                },
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": {
                            "runs": [
                                { "text": "周杰伦", "navigationEndpoint": { "browseEndpoint": { "browseId": "UC123" } } },
                                { "text": " • " },
                                { "text": "叶惠美", "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_123" } } },
                                { "text": " • " },
                                { "text": "4:29" }
                            ]
                        }
                    }
                }
            ]
        });
        let t = parse_track_from_list_item(&item, None, None).unwrap();
        assert_eq!(t.key.provider, ProviderId::YouTubeMusic);
        assert_eq!(t.id(), "dQw4w9WgXcQ");
        assert_eq!(t.name, "晴天");
        assert_eq!(t.artists[0].name, "周杰伦");
        assert_eq!(t.artists[0].id, "UC123");
        assert_eq!(t.album.name, "叶惠美");
        assert_eq!(t.album.id, "MPREb_123");
        assert_eq!(t.duration_ms, 269_000);
    }

    #[test]
    fn parse_charts_strips_vl_and_dedups() {
        let v = json!({
            "contents": [
                {
                    "musicTwoRowItemRenderer": {
                        "title": { "runs": [{ "text": "Daily Top Music Videos - Global" }] },
                        "subtitle": { "runs": [{ "text": "Updated daily" }] },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "VLPL4fGSI1pDJn6t3TXLGiiJdD-sZbrG3tG0" } }
                    }
                },
                {
                    "musicTwoRowItemRenderer": {
                        "title": { "runs": [{ "text": "Duplicate" }] },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "VLPL4fGSI1pDJn6t3TXLGiiJdD-sZbrG3tG0" } }
                    }
                },
                {
                    "musicTwoRowItemRenderer": {
                        "title": { "runs": [{ "text": "Artist channel" }] },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "UC12345" } }
                    }
                }
            ]
        });
        let charts = parse_charts(&v);
        assert_eq!(charts.len(), 1);
        assert_eq!(charts[0].id, "PL4fGSI1pDJn6t3TXLGiiJdD-sZbrG3tG0");
        assert_eq!(charts[0].update_hint.as_deref(), Some("Updated daily"));
    }
}
