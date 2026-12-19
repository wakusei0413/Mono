//! Bilibili JSON -> Mono models.
//!
//! Track ids: a video's first part is its bare `BV…` id; every other part is
//! `BV…:<cid>`. A video with several parts is also an album (its id is the
//! `BV…`), so the parts can be listed and played one by one.

use mono_core::{
    Album, AlbumSummary, Artist, ArtistSummary, Chapter, Comment, LyricLine, Lyrics,
    PlaylistSummary, ProviderId, Track, TrackKey, UserProfile,
};
use serde_json::Value;

/// The `BV…` part of a track id.
pub fn bvid_of(track_id: &str) -> &str {
    track_id.split(':').next().unwrap_or(track_id)
}

/// The explicit part (`cid`) of a track id, if any.
pub fn cid_of(track_id: &str) -> Option<u64> {
    track_id.split_once(':').and_then(|(_, c)| c.parse().ok())
}

pub fn track_id(bvid: &str, cid: u64, first_part: bool) -> String {
    if first_part || cid == 0 {
        bvid.to_string()
    } else {
        format!("{bvid}:{cid}")
    }
}

pub fn u64_of(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| v.as_i64().map(|n| n.max(0) as u64))
        .or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .unwrap_or(0)
}

pub fn str_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// `//i0.hdslb.com/…` and `http://…` -> `https://…`.
pub fn image_url(v: &Value) -> Option<String> {
    let s = v.as_str().filter(|s| !s.is_empty())?;
    Some(if let Some(rest) = s.strip_prefix("//") {
        format!("https://{rest}")
    } else if let Some(rest) = s.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        s.to_string()
    })
}

/// Search results wrap matches in `<em class="keyword">…</em>` and escape
/// entities. Only well-formed HTML tags are stripped so an unclosed `<` (such
/// as `"x < 5"`) keeps the rest of the text intact.
pub fn plain_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let after_lt = &rest[lt + 1..];
        let looks_like_tag = after_lt
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '/');
        if looks_like_tag
            && let Some(gt) = after_lt.find('>')
            && !after_lt[..gt].contains('<')
        {
            rest = &after_lt[gt + 1..];
            continue;
        }
        out.push('<');
        rest = after_lt;
    }
    out.push_str(rest);
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .trim()
        .to_string()
}

/// Seconds as a number, or `"4:13"` / `"1:02:03"` strings.
pub fn duration_ms(v: &Value) -> u64 {
    if let Some(s) = v.as_str() {
        let mut secs = 0u64;
        for part in s.split(':') {
            secs = secs
                .saturating_mul(60)
                .saturating_add(part.trim().parse::<u64>().unwrap_or(0));
        }
        return secs.saturating_mul(1000);
    }
    u64_of(v).saturating_mul(1000)
}

fn owner(v: &Value) -> Option<Artist> {
    for key in ["owner", "upper", "author"] {
        let o = &v[key];
        if o.is_object()
            && let (Some(id), Some(name)) = (str_of(&o["mid"]), o["name"].as_str())
        {
            return Some(Artist {
                id,
                name: name.to_string(),
            });
        }
    }
    // Search / space lists: `author` is the name, `mid` the id.
    let name = v["author"].as_str().filter(|s| !s.is_empty())?;
    Some(Artist {
        id: str_of(&v["mid"]).unwrap_or_default(),
        name: name.to_string(),
    })
}

/// One video (its first part) from any listing: search, favourites,
/// related videos, a creator's uploads, the recommendation feed, …
pub fn video(v: &Value) -> Option<Track> {
    let bvid = v["bvid"]
        .as_str()
        .or_else(|| v["bv_id"].as_str())
        .filter(|s| s.starts_with("BV"))?
        .to_string();
    let title = plain_text(v["title"].as_str().unwrap_or_default());
    // Favourites keep deleted videos as "已失效视频".
    if title.is_empty() || u64_of(&v["attr"]) & 1 == 1 {
        return None;
    }
    let cover = image_url(&v["pic"]).or_else(|| image_url(&v["cover"]));
    let parts = u64_of(&v["page"]).max(u64_of(&v["videos"]));
    let duration = ["duration", "length"]
        .iter()
        .map(|k| duration_ms(&v[*k]))
        .find(|d| *d > 0)
        .unwrap_or(0);
    let album = if parts > 1 {
        Album {
            id: bvid.clone(),
            name: title.clone(),
            cover_url: cover,
        }
    } else {
        Album {
            id: String::new(),
            name: String::new(),
            cover_url: cover,
        }
    };
    Some(Track {
        key: TrackKey {
            provider: ProviderId::Bilibili,
            id: bvid,
        },
        name: title,
        alias: None,
        artists: owner(v).into_iter().collect(),
        album,
        duration_ms: duration,
        vip: false,
    })
}

pub fn videos(v: &Value) -> Vec<Track> {
    let mut out: Vec<Track> = Vec::new();
    for t in v.as_array().into_iter().flatten().filter_map(video) {
        if !out.iter().any(|o| o.key.id == t.key.id) {
            out.push(t);
        }
    }
    out
}

/// The parts of a video (`/x/web-interface/view`) as tracks. A single-part
/// video gives one track named after the video.
pub fn video_parts(view: &Value) -> Vec<Track> {
    let Some(bvid) = view["bvid"].as_str() else {
        return Vec::new();
    };
    let title = view["title"].as_str().unwrap_or_default().to_string();
    let cover = image_url(&view["pic"]);
    let mut artists: Vec<Artist> = view["staff"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            Some(Artist {
                id: str_of(&s["mid"])?,
                name: s["name"].as_str()?.to_string(),
            })
        })
        .collect();
    if artists.is_empty() {
        artists.extend(owner(view));
    }
    let pages = view["pages"].as_array().cloned().unwrap_or_default();
    let multi = pages.len() > 1;
    let album = Album {
        id: if multi {
            bvid.to_string()
        } else {
            String::new()
        },
        name: if multi { title.clone() } else { String::new() },
        cover_url: cover,
    };
    if pages.is_empty() {
        return Vec::new();
    }
    pages
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let part = p["part"].as_str().unwrap_or_default().trim().to_string();
            Track {
                key: TrackKey {
                    provider: ProviderId::Bilibili,
                    id: track_id(bvid, u64_of(&p["cid"]), i == 0),
                },
                name: if multi && !part.is_empty() {
                    part
                } else {
                    title.clone()
                },
                alias: None,
                artists: artists.clone(),
                album: album.clone(),
                duration_ms: duration_ms(&p["duration"]),
                vip: false,
            }
        })
        .collect()
}

pub fn video_album(view: &Value) -> Option<AlbumSummary> {
    Some(AlbumSummary {
        id: view["bvid"].as_str()?.to_string(),
        name: view["title"].as_str()?.to_string(),
        cover_url: image_url(&view["pic"]),
        artist_name: view["owner"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        track_count: view["pages"].as_array().map_or(1, |p| p.len() as u64),
    })
}

/// A favourites folder (`/x/v3/fav/folder/…`).
pub fn folder(v: &Value, me: Option<&UserProfile>) -> Option<PlaylistSummary> {
    let id = u64_of(&v["id"]);
    if id == 0 {
        return None;
    }
    // Collected lists also carry subscribed 合集 (type 21).
    let id = if u64_of(&v["type"]) == 21 {
        format!("season:{id}")
    } else {
        id.to_string()
    };
    let upper = &v["upper"];
    let creator = if upper.is_object() {
        Some(UserProfile {
            id: str_of(&upper["mid"]).unwrap_or_default(),
            nickname: upper["name"].as_str().unwrap_or_default().to_string(),
            avatar_url: image_url(&upper["face"]),
        })
    } else {
        me.cloned()
    };
    Some(PlaylistSummary {
        id,
        name: v["title"].as_str().unwrap_or_default().to_string(),
        cover_url: image_url(&v["cover"]),
        play_count: u64_of(&v["cnt_info"]["play"]).max(u64_of(&v["view_count"])),
        track_count: u64_of(&v["media_count"]),
        creator,
        is_liked: false,
    })
}

pub fn user(v: &Value) -> Option<UserProfile> {
    Some(UserProfile {
        id: str_of(&v["mid"])?,
        nickname: v["uname"]
            .as_str()
            .or_else(|| v["name"].as_str())
            .unwrap_or_default()
            .to_string(),
        avatar_url: image_url(&v["face"]).or_else(|| image_url(&v["upic"])),
    })
}

/// A creator from search (`bili_user`), followings or a user card.
pub fn creator(v: &Value) -> Option<ArtistSummary> {
    let id = str_of(&v["mid"])?;
    if id == "0" {
        return None;
    }
    Some(ArtistSummary {
        id,
        name: plain_text(
            v["uname"]
                .as_str()
                .or_else(|| v["name"].as_str())
                .unwrap_or_default(),
        ),
        avatar_url: image_url(&v["face"]).or_else(|| image_url(&v["upic"])),
        album_count: u64_of(&v["videos"]),
        description: v["sign"]
            .as_str()
            .or_else(|| v["usign"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    })
}

pub fn creators(v: &Value) -> Vec<ArtistSummary> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(creator)
        .collect()
}

/// A 合集 / 系列 meta block (`seasons_series_list`).
pub fn season_meta(meta: &Value, owner_name: &str) -> Option<AlbumSummary> {
    let (id, prefix) = if let Some(id) = str_of(&meta["season_id"]) {
        (id, "season".to_string())
    } else {
        let sid = str_of(&meta["series_id"])?;
        let mid = str_of(&meta["mid"]).unwrap_or_default();
        (sid, format!("series:{mid}"))
    };
    Some(AlbumSummary {
        id: format!("{prefix}:{id}"),
        name: meta["name"].as_str().unwrap_or_default().to_string(),
        cover_url: image_url(&meta["cover"]),
        artist_name: owner_name.to_string(),
        track_count: u64_of(&meta["total"]),
    })
}

pub fn comment(v: &Value) -> Option<Comment> {
    let id = str_of(&v["rpid"])?;
    let m = &v["member"];
    let location = v["reply_control"]["location"]
        .as_str()
        .map(|s| {
            s.split_once('：')
                .map(|(_, l)| l)
                .unwrap_or(s)
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty());
    Some(Comment {
        id,
        user: UserProfile {
            id: str_of(&m["mid"]).unwrap_or_default(),
            nickname: m["uname"].as_str().unwrap_or_default().to_string(),
            avatar_url: image_url(&m["avatar"]),
        },
        content: v["content"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        time_ms: u64_of(&v["ctime"]).saturating_mul(1000),
        liked_count: u64_of(&v["like"]),
        liked: u64_of(&v["action"]) == 1,
        location,
        reply_to: None,
    })
}

pub fn comments(v: &Value) -> Vec<Comment> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(comment)
        .collect()
}

/// A BCC subtitle file (`{"body": [{"from", "to", "content"}]}`) as lyrics.
pub fn subtitle(v: &Value) -> Lyrics {
    let lines = v["body"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let from = l["from"].as_f64()?;
            let to = l["to"].as_f64().unwrap_or(from);
            let text = l["content"]
                .as_str()?
                .split(['\n', '\r'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            (!text.is_empty()).then(|| LyricLine {
                time_ms: (from * 1000.0).round() as u64,
                duration_ms: ((to - from).max(0.0) * 1000.0).round() as u64,
                text,
                words: Vec::new(),
                translation: None,
                romaji: None,
                is_duet_secondary: false,
                bg_text: None,
                bg_words: Vec::new(),
            })
        })
        .collect();
    Lyrics { lines }
}

/// 分段章节 (`view_points` of `/x/player/wbi/v2`).
pub fn chapters(v: &Value) -> Vec<Chapter> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let title = c["content"].as_str()?.trim().to_string();
            (!title.is_empty()).then(|| Chapter {
                start_ms: u64_of(&c["from"]).saturating_mul(1000),
                end_ms: u64_of(&c["to"]).saturating_mul(1000),
                title,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ids() {
        assert_eq!(bvid_of("BV1xx411c7mD:123"), "BV1xx411c7mD");
        assert_eq!(cid_of("BV1xx411c7mD:123"), Some(123));
        assert_eq!(cid_of("BV1xx411c7mD"), None);
        assert_eq!(track_id("BV1", 5, true), "BV1");
        assert_eq!(track_id("BV1", 5, false), "BV1:5");
    }

    #[test]
    fn search_video() {
        let t = video(&json!({
            "bvid": "BV1abc",
            "title": "<em class=\"keyword\">晴天</em> &amp; 钢琴",
            "author": "某UP",
            "mid": 42,
            "pic": "//i0.hdslb.com/bfs/archive/x.jpg",
            "duration": "4:13",
        }))
        .unwrap();
        assert_eq!(t.name, "晴天 & 钢琴");
        assert_eq!(t.artists[0].id, "42");
        assert_eq!(t.duration_ms, 253_000);
        assert_eq!(
            t.album.cover_url.as_deref(),
            Some("https://i0.hdslb.com/bfs/archive/x.jpg")
        );
        assert!(t.album.id.is_empty());
    }

    #[test]
    fn fav_media_with_parts() {
        let t = video(&json!({
            "bvid": "BV1abc", "title": "合集", "page": 3, "duration": 600,
            "upper": {"mid": 7, "name": "UP"}, "cover": "http://a/b.jpg", "attr": 0
        }))
        .unwrap();
        assert_eq!(t.album.id, "BV1abc");
        assert_eq!(t.artists[0].name, "UP");
        assert!(video(&json!({"bvid": "BV1x", "title": "已失效视频", "attr": 9})).is_none());
    }

    #[test]
    fn parts_of_a_video() {
        let view = json!({
            "bvid": "BV1abc", "title": "演唱会", "pic": "https://p.jpg",
            "owner": {"mid": 1, "name": "UP"},
            "pages": [
                {"cid": 11, "part": "开场", "duration": 60},
                {"cid": 12, "part": "第二首", "duration": 200}
            ]
        });
        let parts = video_parts(&view);
        assert_eq!(parts[0].key.id, "BV1abc");
        assert_eq!(parts[1].key.id, "BV1abc:12");
        assert_eq!(parts[1].name, "第二首");
        assert_eq!(parts[1].album.id, "BV1abc");
    }

    #[test]
    fn subtitle_lines() {
        let l = subtitle(&json!({"body": [
            {"from": 0.5, "to": 2.25, "content": "第一句\n换行"},
            {"from": 3.0, "to": 4.0, "content": "  "}
        ]}));
        assert_eq!(l.lines.len(), 1);
        assert_eq!(l.lines[0].time_ms, 500);
        assert_eq!(l.lines[0].duration_ms, 1750);
        assert_eq!(l.lines[0].text, "第一句 换行");
    }

    #[test]
    fn plain_text_preserves_unclosed_angle_bracket() {
        assert_eq!(
            plain_text(r#"<em class="keyword">x</em> < 5 的教程"#),
            "x < 5 的教程"
        );
        assert_eq!(plain_text("a < b > c"), "a < b > c");
        assert_eq!(plain_text("<em>晴天</em> &amp; 钢琴"), "晴天 & 钢琴");
    }

    #[test]
    fn duration_and_timestamps_saturate() {
        assert_eq!(duration_ms(&json!(u64::MAX)), u64::MAX);
        assert_eq!(duration_ms(&json!("9999999999999999999:00")), u64::MAX);
        assert_eq!(duration_ms(&json!("99999999999999999999:00")), 0);
        let c = comment(&json!({ "rpid": 1, "ctime": u64::MAX })).unwrap();
        assert_eq!(c.time_ms, u64::MAX);
        let ch = chapters(&json!([{ "content": "intro", "from": u64::MAX, "to": u64::MAX }]));
        assert_eq!(ch[0].start_ms, u64::MAX);
        assert_eq!(ch[0].end_ms, u64::MAX);
    }
}
