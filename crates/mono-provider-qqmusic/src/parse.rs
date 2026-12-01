//! JSON response parsers turning QQ Music `musicu.fcg` / CGI payloads into
//! `mono-core` domain models.

use mono_core::{
    Album, AlbumSummary, Artist, ArtistSummary, ChartSummary, Comment, PlaylistSummary, ProviderId,
    Quality, RankTrend, Track, TrackKey, UserProfile,
};
use rust_i18n::t;
use serde_json::Value;

pub fn album_cover(album_mid: &str) -> Option<String> {
    let mid = album_mid.trim();
    if mid.is_empty() || mid == "0" {
        return None;
    }
    Some(format!(
        "https://y.gtimg.cn/music/photo_new/T002R300x300M000{mid}.jpg"
    ))
}

pub fn singer_avatar(singer_mid: &str) -> Option<String> {
    let mid = singer_mid.trim();
    if mid.is_empty() || mid == "0" {
        return None;
    }
    Some(format!(
        "https://y.gtimg.cn/music/photo_new/T001R300x300M000{mid}.jpg"
    ))
}

pub fn https_url(v: &Value) -> Option<String> {
    let s = v.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix("http://") {
        Some(format!("https://{rest}"))
    } else if s.starts_with("//") {
        Some(format!("https:{s}"))
    } else {
        Some(s.to_string())
    }
}

pub fn id_str(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        let s = s.trim();
        if !s.is_empty() && s != "0" {
            return Some(s.to_string());
        }
    }
    if let Some(n) = v.as_u64()
        && n > 0
    {
        return Some(n.to_string());
    }
    if let Some(n) = v.as_i64()
        && n > 0
    {
        return Some(n.to_string());
    }
    None
}

pub fn num_u64(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0)
}

pub fn chart_summary(v: &Value) -> Option<ChartSummary> {
    let id = id_str(&v["topId"])?;
    let name = v["title"]
        .as_str()
        .or_else(|| v["musichallTitle"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let cover_url = https_url(&v["frontPicUrl"])
        .or_else(|| https_url(&v["musichallPicUrl"]))
        .or_else(|| https_url(&v["headPicUrl"]))
        .or_else(|| https_url(&v["mbFrontPicUrl"]));
    let update_hint = v["updateTips"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some(ChartSummary {
        id,
        name,
        cover_url,
        update_hint,
        play_count: num_u64(&v["listenNum"]),
    })
}

pub fn chart_rank_trend(song_meta: &Value) -> Option<RankTrend> {
    let kind = song_meta["rankType"].as_i64().unwrap_or(0);
    let raw_val = song_meta["rankValue"].as_str().unwrap_or("").trim();
    match kind {
        1 => raw_val
            .parse::<u32>()
            .ok()
            .filter(|&n| n > 0)
            .map(RankTrend::Up),
        2 => raw_val
            .parse::<u32>()
            .ok()
            .filter(|&n| n > 0)
            .map(RankTrend::Down),
        3 => Some(RankTrend::Same),
        4 => Some(RankTrend::New),
        6 => raw_val
            .trim_end_matches('%')
            .parse::<u32>()
            .ok()
            .filter(|&n| n > 0)
            .map(RankTrend::Surge),
        _ => None,
    }
}

/// Parse a track object (handles both new `musicu` shape and legacy `songinfo` shape).
/// Returns `(Track, Option<numeric_song_id>, Option<media_mid>)`.
/// `volume.gain` / `volume.peak` of a song object (ReplayGain-style).
pub fn volume_gain(v: &Value) -> Option<(f32, Option<f32>)> {
    let inner = if v["songInfo"].is_object() {
        &v["songInfo"]
    } else if v["song_info"].is_object() {
        &v["song_info"]
    } else {
        v
    };
    let vol = &inner["volume"];
    let gain = vol["gain"].as_f64()?;
    let peak = vol["peak"].as_f64().filter(|p| *p > 0.0);
    (gain != 0.0 || peak.is_some()).then_some((gain as f32, peak.map(|p| p as f32)))
}

pub fn track_with_meta(v: &Value) -> Option<(Track, Option<u64>, Option<String>)> {
    let inner = if v["songInfo"].is_object() {
        &v["songInfo"]
    } else if v["song_info"].is_object() {
        &v["song_info"]
    } else {
        v
    };

    let mid = id_str(&inner["mid"])
        .or_else(|| id_str(&inner["songmid"]))
        .or_else(|| id_str(&inner["id"]))?;
    let numeric_id = num_u64(&inner["id"]).max(num_u64(&inner["songid"]));
    let numeric_id = (numeric_id > 0).then_some(numeric_id);

    let name = inner["name"]
        .as_str()
        .or_else(|| inner["title"].as_str())
        .or_else(|| inner["songname"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }

    let alias = inner["subtitle"]
        .as_str()
        .or_else(|| inner["title_extra"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let artists: Vec<Artist> = inner["singer"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    let name = s["name"]
                        .as_str()
                        .or_else(|| s["title"].as_str())?
                        .trim()
                        .to_string();
                    let id = id_str(&s["mid"]).unwrap_or_default();
                    Some(Artist { id, name })
                })
                .collect()
        })
        .unwrap_or_default();

    let (album_id, album_name, cover_url) = if inner["album"].is_object() {
        let a = &inner["album"];
        let amid = id_str(&a["mid"]).unwrap_or_default();
        let aname = a["name"]
            .as_str()
            .or_else(|| a["title"].as_str())
            .unwrap_or("")
            .to_string();
        let pmid = a["pmid"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&amid);
        let cover = album_cover(pmid);
        (amid, aname, cover)
    } else {
        let amid = id_str(&inner["albummid"]).unwrap_or_default();
        let aname = inner["albumname"].as_str().unwrap_or("").to_string();
        (amid.clone(), aname, album_cover(&amid))
    };

    let interval_secs = num_u64(&inner["interval"]);
    let duration_ms = interval_secs * 1000;
    let pay_play = num_u64(&inner["pay"]["pay_play"]).max(num_u64(&inner["pay"]["payplay"]));
    let media_mid = inner["file"]["media_mid"]
        .as_str()
        .or_else(|| inner["strMediaMid"].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let track = Track {
        key: TrackKey {
            provider: ProviderId::QqMusic,
            id: mid,
        },
        name,
        alias,
        artists,
        album: Album {
            id: album_id,
            name: album_name,
            cover_url,
        },
        duration_ms,
        vip: pay_play == 1,
    };
    Some((track, numeric_id, media_mid))
}

pub fn file_qualities(file: &Value) -> Vec<Quality> {
    let mut out = Vec::new();
    if num_u64(&file["size_128mp3"]) > 0
        || num_u64(&file["size_128"]) > 0
        || num_u64(&file["size_96aac"]) > 0
    {
        out.push(Quality::Standard);
    }
    if num_u64(&file["size_320mp3"]) > 0 || num_u64(&file["size_320"]) > 0 {
        out.push(Quality::Higher);
    }
    if num_u64(&file["size_flac"]) > 0 {
        out.push(Quality::Lossless);
    }
    if num_u64(&file["size_hires"]) > 0 || num_u64(&file["size_new"][0]) > 0 {
        out.push(Quality::HiRes);
    }
    if out.is_empty() {
        out.push(Quality::Standard);
    }
    out
}

pub fn playlist_summary(v: &Value) -> Option<PlaylistSummary> {
    let id = id_str(&v["tid"])
        .or_else(|| id_str(&v["dissid"]))
        .or_else(|| id_str(&v["content_id"]))
        .or_else(|| id_str(&v["disstid"]))
        .or_else(|| id_str(&v["id"]))?;
    let name = v["title"]
        .as_str()
        .or_else(|| v["dirName"].as_str())
        .or_else(|| v["dissname"].as_str())
        .or_else(|| v["diss_name"].as_str())
        .or_else(|| v["name"].as_str())?
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let cover_url = https_url(&v["cover"])
        .or_else(|| https_url(&v["cover"]["medium_url"]))
        .or_else(|| https_url(&v["cover"]["default_url"]))
        .or_else(|| https_url(&v["cover"]["small_url"]))
        .or_else(|| https_url(&v["bigpicUrl"]))
        .or_else(|| https_url(&v["picUrl"]))
        .or_else(|| https_url(&v["imgurl"]))
        .or_else(|| https_url(&v["logo"]))
        .or_else(|| https_url(&v["cover_url_big"]))
        .or_else(|| https_url(&v["pic_url"]));
    let play_count = num_u64(&v["play_cnt"])
        .max(num_u64(&v["listen_num"]))
        .max(num_u64(&v["listennum"]))
        .max(num_u64(&v["access_num"]))
        .max(num_u64(&v["visitnum"]));
    let track_count = num_u64(&v["song_cnt"])
        .max(num_u64(&v["song_count"]))
        .max(num_u64(&v["songNum"]))
        .max(num_u64(&v["songnum"]))
        .max(num_u64(&v["total_song_num"]));
    let creator_name = v["creator"]["nick"]
        .as_str()
        .or_else(|| v["creator"]["name"].as_str())
        .or_else(|| v["creator_info"]["nick"].as_str())
        .or_else(|| v["nickname"].as_str())
        .or_else(|| v["username"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let creator_id = id_str(&v["creator"]["encrypt_uin"])
        .or_else(|| id_str(&v["creator"]["uin"]))
        .or_else(|| id_str(&v["creator"]["qq"]))
        .or_else(|| id_str(&v["creator_info"]["uin"]))
        .or_else(|| id_str(&v["encrypt_uin"]))
        .or_else(|| id_str(&v["uin"]))
        .unwrap_or_default();
    let creator = creator_name.map(|nickname| UserProfile {
        id: creator_id,
        nickname,
        avatar_url: https_url(&v["creator"]["avatar"])
            .or_else(|| https_url(&v["creator"]["avatarUrl"]))
            .or_else(|| https_url(&v["creator_info"]["avatar"])),
    });
    let dirid = num_u64(&v["dirid"]).max(num_u64(&v["dirId"]));
    let is_liked = dirid == 201 || name.as_str() == t!("fallback.liked_playlist").as_ref();
    Some(PlaylistSummary {
        id,
        name,
        cover_url,
        play_count,
        track_count,
        creator,
        is_liked,
    })
}

pub fn album_summary(v: &Value) -> Option<AlbumSummary> {
    let id = id_str(&v["albumMID"])
        .or_else(|| id_str(&v["albumMid"]))
        .or_else(|| id_str(&v["album_mid"]))
        .or_else(|| id_str(&v["albummid"]))
        .or_else(|| id_str(&v["mid"]))?;
    let name = v["albumName"]
        .as_str()
        .or_else(|| v["album_name"].as_str())
        .or_else(|| v["albumname"].as_str())
        .or_else(|| v["name"].as_str())?
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let artist_name = v["singerName"]
        .as_str()
        .or_else(|| v["singer_name"].as_str())
        .or_else(|| v["singername"].as_str())
        .map(str::to_string)
        .or_else(|| {
            v["v_singer"]
                .as_array()
                .or_else(|| v["singer_list"].as_array())
                .or_else(|| v["singers"].as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| {
                            s["name"]
                                .as_str()
                                .or_else(|| s["singer_name"].as_str())
                                .or_else(|| s["singerName"].as_str())
                        })
                        .collect::<Vec<_>>()
                        .join(" / ")
                })
        })
        .unwrap_or_default();
    let cover_url = https_url(&v["albumPic"])
        .or_else(|| https_url(&v["logo"]))
        .or_else(|| https_url(&v["pic"]))
        .or_else(|| album_cover(&id));
    let track_count = num_u64(&v["song_count"])
        .max(num_u64(&v["total_num"]))
        .max(num_u64(&v["songnum"]));
    Some(AlbumSummary {
        id,
        name,
        cover_url,
        artist_name,
        track_count,
    })
}

pub fn artist_summary(v: &Value) -> Option<ArtistSummary> {
    let id = id_str(&v["singerMID"])
        .or_else(|| id_str(&v["singerMid"]))
        .or_else(|| id_str(&v["singer_mid"]))
        .or_else(|| id_str(&v["MID"]))
        .or_else(|| id_str(&v["mid"]))?;
    let name = v["singerName"]
        .as_str()
        .or_else(|| v["singer_name"].as_str())
        .or_else(|| v["Name"].as_str())
        .or_else(|| v["name"].as_str())?
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let avatar_url = https_url(&v["singerPic"])
        .or_else(|| https_url(&v["AvatarUrl"]))
        .or_else(|| https_url(&v["pic"]))
        .or_else(|| singer_avatar(&id));
    let album_count = num_u64(&v["albumNum"])
        .max(num_u64(&v["album_num"]))
        .max(num_u64(&v["total_album"]));
    Some(ArtistSummary {
        id,
        name,
        avatar_url,
        album_count,
        description: None,
    })
}

pub fn comments(v: &Value) -> Vec<Comment> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    arr.iter().filter_map(comment).collect()
}

/// QQ Music sends line breaks in comments as a literal `\n` (backslash, n).
fn comment_text(raw: &str) -> String {
    raw.replace("\\r\\n", "\n")
        .replace("\\n", "\n")
        .replace("\r\n", "\n")
        .trim()
        .to_string()
}

pub fn comment(v: &Value) -> Option<Comment> {
    let id = id_str(&v["CmId"])
        .or_else(|| id_str(&v["commentid"]))
        .or_else(|| id_str(&v["id"]))?;
    let content = v["Content"]
        .as_str()
        .or_else(|| v["rootcommentcontent"].as_str())
        .map(comment_text)?;
    if content.is_empty() {
        return None;
    }
    let nickname = v["Nick"]
        .as_str()
        .or_else(|| v["nick"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| t!("fallback.qq_user_generic").into_owned());
    let uid = id_str(&v["EncryptUin"])
        .or_else(|| id_str(&v["uin"]))
        .unwrap_or_default();
    let avatar_url = https_url(&v["Avatar"]).or_else(|| https_url(&v["avatarurl"]));
    let pub_time = num_u64(&v["PubTime"]).max(num_u64(&v["time"]));
    let time_ms = if pub_time > 10_000_000_000 {
        pub_time
    } else {
        pub_time * 1000
    };
    let liked_count = num_u64(&v["PraiseNum"]).max(num_u64(&v["praisenum"]));
    let liked = num_u64(&v["IsPraised"]) == 1 || num_u64(&v["ispraise"]) == 1;
    let location = v["Location"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let reply_to = v["RepliedComments"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|r| {
            let who = r["Nick"].as_str()?.trim();
            let text = comment_text(r["Content"].as_str()?);
            (!who.is_empty() && !text.is_empty()).then(|| (who.to_string(), text))
        });

    Some(Comment {
        id,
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
        reply_to,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_literal_newlines_become_line_breaks() {
        let v = serde_json::json!({
            "CmId": "1",
            "Nick": "a",
            "Content": "诗超绊\n对mygo第10集\n不过歌还是很好听的",
            "RepliedComments": [{ "Nick": "b", "Content": "x\ny" }],
        });
        let c = comment(&v).unwrap();
        assert_eq!(c.content, "诗超绊\n对mygo第10集\n不过歌还是很好听的");
        assert_eq!(c.reply_to.unwrap().1, "x\ny");
    }

    #[test]
    fn chart_rank_trends_parse_all_types() {
        assert_eq!(
            chart_rank_trend(&serde_json::json!({ "rankType": 1, "rankValue": "6" })),
            Some(RankTrend::Up(6))
        );
        assert_eq!(
            chart_rank_trend(&serde_json::json!({ "rankType": 2, "rankValue": "2" })),
            Some(RankTrend::Down(2))
        );
        assert_eq!(
            chart_rank_trend(&serde_json::json!({ "rankType": 3, "rankValue": "0" })),
            Some(RankTrend::Same)
        );
        assert_eq!(
            chart_rank_trend(&serde_json::json!({ "rankType": 4, "rankValue": "0" })),
            Some(RankTrend::New)
        );
        assert_eq!(
            chart_rank_trend(&serde_json::json!({ "rankType": 6, "rankValue": "195%" })),
            Some(RankTrend::Surge(195))
        );
    }
}
