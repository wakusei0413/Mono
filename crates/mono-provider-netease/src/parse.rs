//! JSON -> domain model mapping.

use mono_core::{
    Album, AlbumSummary, Artist, ArtistSummary, Comment, PlaylistSummary, ProviderId, Track,
    TrackKey, UserProfile,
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
