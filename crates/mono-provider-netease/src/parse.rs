//! JSON -> domain model mapping.

use std::collections::HashMap;

use mono_core::{
    Album, AlbumSummary, Artist, ArtistSummary, ChartSummary, Comment, PlaylistSummary, ProviderId,
    RankTrend, Track, TrackKey, UserProfile,
};
use rust_i18n::t;
use serde_json::Value;

pub fn id(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// NetEase sometimes sends counts as floats (e.g. `1.2E7`).
fn num(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
}

fn s(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

pub fn track(v: &Value) -> Option<Track> {
    let id = id(&v["id"])?;
    let artists = v["ar"]
        .as_array()
        .or_else(|| v["artists"].as_array())
        .map(|a| {
            a.iter()
                .map(|ar| Artist {
                    id: self::id(&ar["id"]).unwrap_or_default(),
                    name: s(&ar["name"])
                        .unwrap_or_else(|| t!("fallback.unknown_artist").into_owned()),
                })
                .collect()
        })
        .unwrap_or_default();
    let al = if v["al"].is_object() {
        &v["al"]
    } else {
        &v["album"]
    };
    let alias = v["alia"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(s)
        .or_else(|| v["tns"].as_array().and_then(|a| a.first()).and_then(s));
    Some(Track {
        key: TrackKey {
            provider: ProviderId::NetEase,
            id,
        },
        name: s(&v["name"]).unwrap_or_default(),
        alias,
        artists,
        album: Album {
            id: self::id(&al["id"]).unwrap_or_default(),
            name: s(&al["name"]).unwrap_or_default(),
            cover_url: s(&al["picUrl"]),
        },
        duration_ms: num(&v["dt"]).or_else(|| num(&v["duration"])).unwrap_or(0),
        vip: v["fee"].as_i64() == Some(1),
    })
}

pub fn tracks(v: &Value) -> Vec<Track> {
    v.as_array()
        .map(|a| a.iter().filter_map(track).collect())
        .unwrap_or_default()
}

/// Parse an entry from `/v1/cloud/get` (`data[]`). Falls back to top-level
/// `songName` / `artist` / `album` fields for unmatched private uploads.
pub fn cloud_track(v: &Value) -> Option<Track> {
    let mut t = track(&v["simpleSong"]).or_else(|| {
        let id = id(&v["songId"])?;
        Some(Track {
            key: TrackKey {
                provider: ProviderId::NetEase,
                id,
            },
            name: s(&v["songName"]).unwrap_or_default(),
            alias: None,
            artists: Vec::new(),
            album: Album {
                id: String::new(),
                name: s(&v["album"]).unwrap_or_default(),
                cover_url: None,
            },
            duration_ms: 0,
            vip: false,
        })
    })?;
    if t.name.is_empty()
        && let Some(name) = s(&v["songName"])
    {
        t.name = name;
    }
    if t.artists.is_empty()
        && let Some(artist_name) = s(&v["artist"]).filter(|a| a != "未知")
    {
        t.artists.push(Artist {
            id: String::new(),
            name: artist_name,
        });
    }
    if t.album.name.is_empty()
        && let Some(album_name) = s(&v["album"]).filter(|a| a != "未知")
    {
        t.album.name = album_name;
    }
    t.vip = false;
    Some(t)
}

pub fn user(v: &Value) -> Option<UserProfile> {
    Some(UserProfile {
        id: id(&v["userId"])?,
        nickname: s(&v["nickname"]).unwrap_or_default(),
        avatar_url: s(&v["avatarUrl"]),
    })
}

pub fn playlist(v: &Value) -> Option<PlaylistSummary> {
    Some(PlaylistSummary {
        id: id(&v["id"])?,
        name: s(&v["name"]).unwrap_or_default(),
        cover_url: s(&v["coverImgUrl"]).or_else(|| s(&v["picUrl"])),
        play_count: num(&v["playCount"])
            .or_else(|| num(&v["playcount"]))
            .unwrap_or(0),
        track_count: num(&v["trackCount"]).unwrap_or(0),
        creator: user(&v["creator"]),
        is_liked: v["specialType"].as_i64() == Some(5),
    })
}

pub fn playlists(v: &Value) -> Vec<PlaylistSummary> {
    v.as_array()
        .map(|a| a.iter().filter_map(playlist).collect())
        .unwrap_or_default()
}

pub fn chart_summary(v: &Value) -> Option<ChartSummary> {
    Some(ChartSummary {
        id: id(&v["id"])?,
        name: s(&v["name"]).unwrap_or_default(),
        cover_url: s(&v["coverImgUrl"]).or_else(|| s(&v["picUrl"])),
        update_hint: s(&v["updateFrequency"]),
        play_count: num(&v["playCount"])
            .or_else(|| num(&v["playcount"]))
            .unwrap_or(0),
    })
}

/// Extract per-track rank movement from NetEase's `playlist.trackIds`.
pub fn chart_trends(track_ids: &[Value]) -> Vec<Option<RankTrend>> {
    let has_lr = track_ids.iter().any(|t| t["lr"].as_u64().is_some());
    track_ids
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            if let Some(ratio) = item["ratio"].as_u64().filter(|&r| r > 0) {
                return Some(RankTrend::Surge(ratio as u32));
            }
            if let Some(lr) = item["lr"].as_u64() {
                let lr = lr as usize;
                return Some(if lr > idx {
                    RankTrend::Up((lr - idx) as u32)
                } else if lr < idx {
                    RankTrend::Down((idx - lr) as u32)
                } else {
                    RankTrend::Same
                });
            }
            if has_lr { Some(RankTrend::New) } else { None }
        })
        .collect()
}

/// Map each track ID in `playlist.trackIds` to its rank movement so filtered
/// or missing songs from `/v3/song/detail` never shift subsequent trends.
pub fn chart_trend_map(track_ids: &[Value]) -> HashMap<String, Option<RankTrend>> {
    let trends = chart_trends(track_ids);
    track_ids
        .iter()
        .zip(trends)
        .filter_map(|(item, trend)| Some((id(&item["id"])?, trend)))
        .collect()
}

pub fn album(v: &Value) -> Option<AlbumSummary> {
    let artist_name = v["artists"]
        .as_array()
        .filter(|a| !a.is_empty())
        .map(|a| {
            a.iter()
                .filter_map(|x| s(&x["name"]))
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .or_else(|| s(&v["artist"]["name"]))
        .unwrap_or_default();
    Some(AlbumSummary {
        id: id(&v["id"])?,
        name: s(&v["name"]).unwrap_or_default(),
        cover_url: s(&v["picUrl"]).or_else(|| s(&v["blurPicUrl"])),
        artist_name,
        track_count: num(&v["size"]).unwrap_or(0),
    })
}

pub fn albums(v: &Value) -> Vec<AlbumSummary> {
    v.as_array()
        .map(|a| a.iter().filter_map(album).collect())
        .unwrap_or_default()
}

pub fn artist(v: &Value) -> Option<ArtistSummary> {
    Some(ArtistSummary {
        id: id(&v["id"])?,
        name: s(&v["name"]).unwrap_or_default(),
        avatar_url: s(&v["picUrl"]).or_else(|| s(&v["img1v1Url"])),
        album_count: num(&v["albumSize"]).unwrap_or(0),
        description: s(&v["briefDesc"]),
    })
}

pub fn artists(v: &Value) -> Vec<ArtistSummary> {
    v.as_array()
        .map(|a| a.iter().filter_map(artist).collect())
        .unwrap_or_default()
}

pub fn comment(v: &Value) -> Option<Comment> {
    let reply_to = v["beReplied"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|r| {
            Some((
                s(&r["user"]["nickname"])?,
                s(&r["content"]).unwrap_or_default(),
            ))
        });
    Some(Comment {
        id: id(&v["commentId"])?,
        user: user(&v["user"]).unwrap_or(UserProfile {
            id: String::new(),
            nickname: t!("fallback.netease_user").into_owned(),
            avatar_url: None,
        }),
        content: s(&v["content"]).unwrap_or_default(),
        time_ms: num(&v["time"]).unwrap_or(0),
        liked_count: num(&v["likedCount"]).unwrap_or(0),
        liked: v["liked"].as_bool().unwrap_or(false),
        location: s(&v["ipLocation"]["location"]),
        reply_to,
    })
}

pub fn comments(v: &Value) -> Vec<Comment> {
    v.as_array()
        .map(|a| a.iter().filter_map(comment).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chart_trends_distinguish_surge_movement_and_new() {
        let items = vec![
            json!({ "id": 1, "lr": 0 }),
            json!({ "id": 2, "lr": 4 }),
            json!({ "id": 3, "lr": 1 }),
            json!({ "id": 4 }),
            json!({ "id": 5, "ratio": 293 }),
        ];
        assert_eq!(
            chart_trends(&items),
            vec![
                Some(RankTrend::Same),
                Some(RankTrend::Up(3)),
                Some(RankTrend::Down(1)),
                Some(RankTrend::New),
                Some(RankTrend::Surge(293)),
            ]
        );
    }

    #[test]
    fn chart_summary_reads_update_frequency() {
        let v = json!({
            "id": 3778678,
            "name": "热歌榜",
            "coverImgUrl": "https://p1.music.126.net/x.jpg",
            "updateFrequency": "每天更新",
            "playCount": 14275346432u64
        });
        let c = chart_summary(&v).unwrap();
        assert_eq!(c.id, "3778678");
        assert_eq!(c.name, "热歌榜");
        assert_eq!(c.update_hint.as_deref(), Some("每天更新"));
        assert_eq!(c.play_count, 14275346432);
    }

    #[test]
    fn chart_trend_map_stays_aligned_by_track_id() {
        let items = vec![
            json!({ "id": 1, "lr": 0 }),
            json!({ "id": 2, "lr": 5 }), // suppose track 2 is unavailable/missing
            json!({ "id": 3, "ratio": 180 }),
        ];
        let map = chart_trend_map(&items);
        assert_eq!(map.get("1").copied().flatten(), Some(RankTrend::Same));
        assert_eq!(map.get("3").copied().flatten(), Some(RankTrend::Surge(180)));
    }
}
