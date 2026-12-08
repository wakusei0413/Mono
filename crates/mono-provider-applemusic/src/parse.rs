//! Apple Music JSON:API -> `mono-core` domain model parsers.

use mono_core::{
    Album, AlbumSummary, Artist, ArtistSummary, ChartSummary, HomeSection, PlaylistSummary,
    ProviderId, Track, TrackKey, UserProfile,
};
use serde_json::Value;

/// Resolve Apple Music's `{w}x{h}` artwork URL template to a concrete HTTPS image URL.
pub fn artwork_url(artwork: Option<&Value>, size: u32) -> Option<String> {
    let art = artwork?;
    let raw = art.get("url").and_then(Value::as_str)?;
    if raw.is_empty() {
        return None;
    }
    let w = art
        .get("width")
        .and_then(Value::as_u64)
        .map(|v| (v as u32).min(size))
        .unwrap_or(size);
    let h = art
        .get("height")
        .and_then(Value::as_u64)
        .map(|v| (v as u32).min(size))
        .unwrap_or(size);
    let url = raw
        .replace("{w}", &w.to_string())
        .replace("{h}", &h.to_string())
        .replace("{f}", "jpg");
    Some(url)
}

/// Extract the best catalog ID for a song or library-song resource.
pub fn song_catalog_id(item: &Value) -> Option<String> {
    let typ = item.get("type").and_then(Value::as_str).unwrap_or("");
    if typ == "songs" {
        return item
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    // Library songs carry `attributes.playParams.catalogId` or `relationships.catalog.data[0].id`.
    if let Some(cid) = item
        .pointer("/attributes/playParams/catalogId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(cid.to_string());
    }
    if let Some(cid) = item
        .pointer("/relationships/catalog/data/0/id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(cid.to_string());
    }
    item.get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Extract the official 30-second AAC preview URL if present on a song resource.
pub fn song_preview_url(item: &Value) -> Option<String> {
    item.pointer("/attributes/previews/0/url")
        .or_else(|| item.pointer("/relationships/catalog/data/0/attributes/previews/0/url"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Parse a catalog `songs` or library `library-songs` item into a [`Track`].
pub fn parse_track(item: &Value) -> Option<Track> {
    let id = song_catalog_id(item)?;
    let attrs = item.get("attributes")?;
    let name = attrs
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();

    let catalog = item.pointer("/relationships/catalog/data/0");
    let cat_attrs = catalog.and_then(|c| c.get("attributes"));

    let duration_ms = attrs
        .get("durationInMillis")
        .or_else(|| cat_attrs.and_then(|a| a.get("durationInMillis")))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    // Prefer artist relationships (which include catalog artist IDs) over plain artistName.
    let mut artists: Vec<Artist> = Vec::new();
    let rel_artists = item
        .pointer("/relationships/artists/data")
        .or_else(|| catalog.and_then(|c| c.pointer("/relationships/artists/data")))
        .and_then(Value::as_array);
    if let Some(arr) = rel_artists {
        for a in arr {
            let aid = a
                .pointer("/relationships/catalog/data/0/id")
                .or_else(|| a.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(aname) = a
                .pointer("/attributes/name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                artists.push(Artist {
                    id: if aid.starts_with("r.") {
                        String::new()
                    } else {
                        aid
                    },
                    name: aname.to_string(),
                });
            }
        }
    }
    if artists.is_empty()
        && let Some(artist_name) = attrs
            .get("artistName")
            .or_else(|| cat_attrs.and_then(|a| a.get("artistName")))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    {
        artists.push(Artist {
            id: String::new(),
            name: artist_name.to_string(),
        });
    }

    let album_rel = item
        .pointer("/relationships/albums/data/0")
        .or_else(|| catalog.and_then(|c| c.pointer("/relationships/albums/data/0")));
    let album_id = album_rel
        .and_then(|a| {
            a.pointer("/relationships/catalog/data/0/id")
                .or_else(|| a.pointer("/attributes/playParams/catalogId"))
                .or_else(|| a.get("id"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .to_string();
    let album_name = attrs
        .get("albumName")
        .or_else(|| album_rel.and_then(|a| a.pointer("/attributes/name")))
        .or_else(|| cat_attrs.and_then(|a| a.get("albumName")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let cover_url = artwork_url(
        attrs
            .get("artwork")
            .or_else(|| cat_attrs.and_then(|a| a.get("artwork")))
            .or_else(|| album_rel.and_then(|a| a.pointer("/attributes/artwork"))),
        600,
    );

    Some(Track {
        key: TrackKey {
            provider: ProviderId::AppleMusic,
            id,
        },
        name,
        alias: None,
        artists,
        album: Album {
            id: album_id,
            name: album_name,
            cover_url,
        },
        duration_ms,
        vip: false,
    })
}

/// Parse a catalog `playlists` or library `library-playlists` resource into a [`PlaylistSummary`].
pub fn parse_playlist_summary(item: &Value) -> Option<PlaylistSummary> {
    let raw_id = item.get("id").and_then(Value::as_str)?.to_string();
    let attrs = item.get("attributes")?;
    let name = attrs
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();

    // Library playlists keep their `p.*` id so user edits & private tracks work;
    // catalog playlists keep their `pl.*` id.
    let cover_url = artwork_url(attrs.get("artwork"), 600);
    let track_count = attrs
        .get("trackCount")
        .and_then(Value::as_u64)
        .or_else(|| {
            item.pointer("/relationships/tracks/meta/total")
                .and_then(Value::as_u64)
        })
        .or_else(|| {
            item.pointer("/relationships/tracks/data")
                .and_then(Value::as_array)
                .map(|a| a.len() as u64)
        })
        .unwrap_or(0);

    let curator = attrs
        .get("curatorName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|c| UserProfile {
            id: String::new(),
            nickname: c.to_string(),
            avatar_url: None,
        });

    let is_favorites = attrs
        .get("isFavorites")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || attrs
            .pointer("/playParams/globalId")
            .and_then(Value::as_str)
            .is_some_and(|g| g.eq_ignore_ascii_case("favorites"));

    Some(PlaylistSummary {
        id: raw_id,
        name,
        cover_url,
        play_count: 0,
        track_count,
        creator: curator,
        is_liked: is_favorites,
    })
}

/// Extract description text from a playlist or album resource (stripping HTML tags).
pub fn parse_description(item: &Value) -> Option<String> {
    let attrs = item.get("attributes")?;
    let raw = attrs
        .pointer("/description/standard")
        .or_else(|| attrs.pointer("/description/short"))
        .or_else(|| attrs.pointer("/editorialNotes/standard"))
        .or_else(|| attrs.pointer("/editorialNotes/short"))
        .or_else(|| attrs.get("artistBio"))
        .and_then(Value::as_str)?;
    let cleaned = strip_html(raw);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Parse a catalog `albums` or library `library-albums` resource into an [`AlbumSummary`].
pub fn parse_album_summary(item: &Value) -> Option<AlbumSummary> {
    let typ = item.get("type").and_then(Value::as_str).unwrap_or("");
    let id = if typ == "albums" {
        item.get("id").and_then(Value::as_str)?.to_string()
    } else {
        item.pointer("/attributes/playParams/catalogId")
            .or_else(|| item.pointer("/relationships/catalog/data/0/id"))
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)?
            .to_string()
    };
    let attrs = item.get("attributes")?;
    let name = attrs
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let artist_name = attrs
        .get("artistName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let track_count = attrs
        .get("trackCount")
        .and_then(Value::as_u64)
        .or_else(|| {
            item.pointer("/relationships/tracks/data")
                .and_then(Value::as_array)
                .map(|a| a.len() as u64)
        })
        .unwrap_or(0);
    let cover_url = artwork_url(
        attrs
            .get("artwork")
            .or_else(|| item.pointer("/relationships/catalog/data/0/attributes/artwork")),
        600,
    );

    Some(AlbumSummary {
        id,
        name,
        cover_url,
        artist_name,
        track_count,
    })
}

/// Parse a catalog `artists` or library `library-artists` resource into an [`ArtistSummary`].
pub fn parse_artist_summary(item: &Value) -> Option<ArtistSummary> {
    let typ = item.get("type").and_then(Value::as_str).unwrap_or("");
    let catalog = item.pointer("/relationships/catalog/data/0");
    let id = if typ == "artists" {
        item.get("id").and_then(Value::as_str)?.to_string()
    } else {
        catalog
            .and_then(|c| c.get("id"))
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)?
            .to_string()
    };
    let attrs = item.get("attributes")?;
    let cat_attrs = catalog.and_then(|c| c.get("attributes"));
    let name = attrs
        .get("name")
        .or_else(|| cat_attrs.and_then(|a| a.get("name")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let avatar_url = artwork_url(
        attrs
            .get("artwork")
            .or_else(|| cat_attrs.and_then(|a| a.get("artwork"))),
        600,
    );
    let album_count = item
        .pointer("/relationships/albums/data")
        .and_then(Value::as_array)
        .map(|a| a.len() as u64)
        .unwrap_or(0);
    let description = parse_description(item).or_else(|| catalog.and_then(parse_description));

    Some(ArtistSummary {
        id,
        name,
        avatar_url,
        album_count,
        description,
    })
}

/// Parse a playlist item from Apple Music's chart lists (`dailyGlobalTopCharts`, `cityCharts`).
pub fn parse_chart_playlist(item: &Value, default_hint: &str) -> Option<ChartSummary> {
    let id = item.get("id").and_then(Value::as_str)?.to_string();
    let attrs = item.get("attributes")?;
    let name = attrs
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let cover_url = artwork_url(attrs.get("artwork"), 600);
    Some(ChartSummary {
        id,
        name,
        cover_url,
        update_hint: Some(default_hint.to_string()),
        play_count: 0,
    })
}

/// Parse `/v1/me/recommendations` response groups into [`HomeSection`] blocks.
pub fn parse_recommendations_home(resp: &Value) -> Vec<HomeSection> {
    let mut sections = Vec::new();
    let Some(groups) = resp.get("data").and_then(Value::as_array) else {
        return sections;
    };
    for group in groups {
        let title = group
            .pointer("/attributes/title/stringForDisplay")
            .or_else(|| group.pointer("/attributes/reason/stringForDisplay"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if title.is_empty() {
            continue;
        }
        let Some(contents) = group
            .pointer("/relationships/contents/data")
            .and_then(Value::as_array)
        else {
            continue;
        };

        let mut playlists = Vec::new();
        let mut tracks = Vec::new();
        for item in contents {
            let typ = item.get("type").and_then(Value::as_str).unwrap_or("");
            match typ {
                "playlists" | "library-playlists" => {
                    if let Some(pl) = parse_playlist_summary(item) {
                        playlists.push(pl);
                    }
                }
                "songs" | "library-songs" => {
                    if let Some(t) = parse_track(item) {
                        tracks.push(t);
                    }
                }
                _ => {}
            }
        }
        if !playlists.is_empty() {
            sections.push(HomeSection::PlaylistGrid {
                title,
                items: playlists,
            });
        } else if !tracks.is_empty() {
            sections.push(HomeSection::TrackGrid {
                title,
                items: tracks,
            });
        }
    }
    sections
}

/// Strip simple HTML tags (`<br />`, `<i>`, etc.) and decode common entities from Apple Music editorial notes.
pub fn strip_html(raw: &str) -> String {
    let normalized = raw
        .replace("<br />", "\n")
        .replace("<br/>", "\n")
        .replace("<br>", "\n")
        .replace("</p>", "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut in_tag = false;
    for ch in normalized.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_catalog_song_with_relationships_and_artwork() {
        let item = json!({
            "id": "535824738",
            "type": "songs",
            "attributes": {
                "name": "晴天",
                "artistName": "周杰伦",
                "albumName": "叶惠美",
                "durationInMillis": 269747,
                "artwork": {
                    "width": 1400,
                    "height": 1529,
                    "url": "https://is1-ssl.mzstatic.com/image/thumb/JAY.jpg/{w}x{h}bb.jpg"
                },
                "previews": [
                    { "url": "https://audio-ssl.itunes.apple.com/preview.m4a" }
                ]
            },
            "relationships": {
                "artists": {
                    "data": [{ "id": "300117743", "type": "artists", "attributes": { "name": "周杰伦" } }]
                },
                "albums": {
                    "data": [{ "id": "535824731", "type": "albums", "attributes": { "name": "叶惠美" } }]
                }
            }
        });
        let t = parse_track(&item).unwrap();
        assert_eq!(t.key.provider, ProviderId::AppleMusic);
        assert_eq!(t.key.id, "535824738");
        assert_eq!(t.name, "晴天");
        assert_eq!(t.duration_ms, 269747);
        assert_eq!(t.artists.len(), 1);
        assert_eq!(t.artists[0].id, "300117743");
        assert_eq!(t.album.id, "535824731");
        assert_eq!(
            t.album.cover_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/JAY.jpg/600x600bb.jpg")
        );
        assert_eq!(
            song_preview_url(&item).as_deref(),
            Some("https://audio-ssl.itunes.apple.com/preview.m4a")
        );
    }

    #[test]
    fn normalizes_library_song_to_catalog_id() {
        let item = json!({
            "id": "i.abc123",
            "type": "library-songs",
            "attributes": {
                "name": "Nightglow",
                "artistName": "Tanya Chua",
                "albumName": "Single",
                "durationInMillis": 210000,
                "playParams": {
                    "id": "i.abc123",
                    "catalogId": "1440857781",
                    "kind": "song"
                }
            }
        });
        let t = parse_track(&item).unwrap();
        assert_eq!(t.key.id, "1440857781");
    }

    #[test]
    fn strips_html_from_editorial_notes() {
        let item = json!({
            "attributes": {
                "editorialNotes": {
                    "standard": "第一段<br /><i>R&amp;B</i> 风格"
                }
            }
        });
        assert_eq!(
            parse_description(&item).as_deref(),
            Some("第一段\nR&B 风格")
        );
    }
}
