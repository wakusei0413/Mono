//! Spotify web GraphQL responses → Mono models.
//!
//! The same entity comes in slightly different shapes depending on the
//! operation (`duration` vs `trackDuration`, `uri` inside `data` or as a
//! sibling `_uri`, …), so every parser here is lenient.

use mono_core::{
    Album, AlbumSummary, Artist, ArtistSummary, HomeSection, PlaylistSummary, ProviderId, Track,
    TrackKey, UserProfile,
};
use serde_json::Value;

/// The id part of `spotify:<kind>:<id>`.
pub fn id_of(uri: &str) -> &str {
    uri.rsplit(':').next().unwrap_or(uri)
}

fn kind_of(uri: &str) -> &str {
    uri.split(':').nth(1).unwrap_or_default()
}

fn str_of(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

/// The largest image of a `{ sources: [{ url, width }] }` object.
pub fn image(v: &Value) -> Option<String> {
    let sources = v["sources"].as_array()?;
    sources
        .iter()
        .max_by_key(|s| s["width"].as_u64().unwrap_or(0))
        .and_then(|s| str_of(&s["url"]))
}

/// Plain text from Spotify's lightly HTML-formatted descriptions / bios.
pub fn plain_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .trim()
        .to_string()
}

fn artists(v: &Value) -> Vec<Artist> {
    v["items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|a| {
                    let name = str_of(&a["profile"]["name"]).or_else(|| str_of(&a["name"]))?;
                    let id = a["uri"]
                        .as_str()
                        .map(|u| id_of(u).to_string())
                        .or_else(|| str_of(&a["id"]))
                        .unwrap_or_default();
                    Some(Artist { id, name })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A track object; `uri` is the sibling `_uri` when `v` lacks one.
pub fn track(v: &Value, uri: Option<&str>) -> Option<Track> {
    let uri = v["uri"].as_str().or(uri).or(v["_uri"].as_str())?;
    if kind_of(uri) != "track" {
        return None; // episodes, local files, …
    }
    let name = str_of(&v["name"])?;
    let album_v = &v["albumOfTrack"];
    let album = Album {
        id: album_v["uri"]
            .as_str()
            .map(|u| id_of(u).to_string())
            .or_else(|| str_of(&album_v["id"]))
            .unwrap_or_default(),
        name: str_of(&album_v["name"]).unwrap_or_default(),
        cover_url: image(&album_v["coverArt"]),
    };
    let duration_ms = v["duration"]["totalMilliseconds"]
        .as_u64()
        .or_else(|| v["trackDuration"]["totalMilliseconds"].as_u64())
        .unwrap_or(0);
    Some(Track {
        key: TrackKey {
            provider: ProviderId::Spotify,
            id: id_of(uri).to_string(),
        },
        name,
        alias: None,
        artists: artists(&v["artists"]),
        album,
        duration_ms,
        vip: false,
    })
}

pub fn user(v: &Value) -> Option<UserProfile> {
    let uri = v["uri"].as_str();
    let id = str_of(&v["username"])
        .or_else(|| uri.map(|u| id_of(u).to_string()))
        .or_else(|| str_of(&v["id"]))?;
    Some(UserProfile {
        nickname: str_of(&v["name"]).unwrap_or_else(|| id.clone()),
        id,
        avatar_url: image(&v["avatar"]),
    })
}

pub fn playlist_summary(v: &Value, uri: Option<&str>) -> Option<PlaylistSummary> {
    let uri = v["uri"].as_str().or(uri)?;
    if kind_of(uri) != "playlist" {
        return None;
    }
    Some(PlaylistSummary {
        id: id_of(uri).to_string(),
        name: str_of(&v["name"])?,
        cover_url: v["images"]["items"]
            .as_array()
            .and_then(|i| i.first())
            .and_then(image),
        play_count: v["followers"].as_u64().unwrap_or(0),
        track_count: v["content"]["totalCount"].as_u64().unwrap_or(0),
        creator: user(&v["ownerV2"]["data"]),
        is_liked: false,
    })
}

pub fn album_summary(v: &Value, uri: Option<&str>) -> Option<AlbumSummary> {
    let uri = v["uri"].as_str().or(uri)?;
    if kind_of(uri) != "album" {
        return None;
    }
    Some(AlbumSummary {
        id: id_of(uri).to_string(),
        name: str_of(&v["name"])?,
        cover_url: image(&v["coverArt"]),
        artist_name: artists(&v["artists"])
            .into_iter()
            .map(|a| a.name)
            .collect::<Vec<_>>()
            .join(" / "),
        track_count: v["tracks"]["totalCount"].as_u64().unwrap_or(0),
    })
}

pub fn artist_summary(v: &Value, uri: Option<&str>) -> Option<ArtistSummary> {
    let uri = v["uri"].as_str().or(uri)?;
    if kind_of(uri) != "artist" {
        return None;
    }
    Some(ArtistSummary {
        id: id_of(uri).to_string(),
        name: str_of(&v["profile"]["name"])?,
        avatar_url: image(&v["visuals"]["avatarImage"]),
        album_count: 0,
        description: None,
    })
}

/// `items[].<wrapper>` of a search result list, unwrapped to the entity.
pub fn search_items<'a>(list: &'a Value) -> impl Iterator<Item = &'a Value> + 'a {
    list["items"].as_array().into_iter().flatten().map(|i| {
        if !i["item"]["data"].is_null() {
            &i["item"]["data"]
        } else {
            &i["data"]
        }
    })
}

/// Home: playlist (and album) shelves.
pub fn home(data: &Value) -> Vec<HomeSection> {
    let mut out = Vec::new();
    let sections = &data["home"]["sectionContainer"]["sections"]["items"];
    for sec in sections.as_array().into_iter().flatten() {
        let title = sec["data"]["title"]["transformedLabel"]
            .as_str()
            .or(sec["data"]["title"]["translatedBaseText"].as_str())
            .or(sec["data"]["title"].as_str())
            .unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let items: Vec<PlaylistSummary> = sec["sectionItems"]["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| playlist_summary(&i["content"]["data"], i["uri"].as_str()))
            .collect();
        if items.len() >= 2 {
            out.push(HomeSection::PlaylistGrid {
                title: title.to_string(),
                items,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_track_shapes() {
        // Search shape: uri inside, `duration`.
        let a = json!({
            "uri": "spotify:track:abc", "name": "晴天",
            "artists": {"items": [{"profile": {"name": "Jay Chou"}, "uri": "spotify:artist:jc"}]},
            "albumOfTrack": {"uri": "spotify:album:al", "name": "叶惠美",
                "coverArt": {"sources": [{"url": "s", "width": 64}, {"url": "l", "width": 640}]}},
            "duration": {"totalMilliseconds": 269746}
        });
        let t = track(&a, None).unwrap();
        assert_eq!(t.id(), "abc");
        assert_eq!(t.artists[0].id, "jc");
        assert_eq!(t.album.cover_url.as_deref(), Some("l"));
        assert_eq!(t.duration_ms, 269746);
        // Library shape: sibling `_uri`, playlist shape: `trackDuration`.
        let b = json!({"name": "x", "trackDuration": {"totalMilliseconds": 5}});
        let t = track(&b, Some("spotify:track:zz")).unwrap();
        assert_eq!((t.id(), t.duration_ms), ("zz", 5));
        assert!(track(&b, Some("spotify:episode:e")).is_none());
    }

    #[test]
    fn strips_html() {
        assert_eq!(
            plain_text(r#"Hits by <a href="spotify:artist:1">Ado</a> &amp; more"#),
            "Hits by Ado & more"
        );
    }
}
