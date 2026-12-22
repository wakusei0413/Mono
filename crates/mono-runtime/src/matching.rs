//! Cross-platform track matching, substitute resolution, and LRC serialization helpers.

use std::sync::Arc;

use mono_core::{
    Lyrics, MusicProvider, PlaybackRoute, ProviderId, Quality, SearchKind, SearchResults, Track,
};

pub fn pick_best_online_match<'a>(local: &Track, candidates: &'a [Track]) -> Option<&'a Track> {
    let norm = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(|c| c.to_lowercase())
            .collect::<String>()
    };
    let target_name = norm(&local.name);
    candidates
        .iter()
        .max_by_key(|c| {
            let mut score = 0i32;
            let cname = norm(&c.name);
            if cname == target_name {
                score += 50;
            } else if cname.contains(&target_name) || target_name.contains(&cname) {
                score += 20;
            }
            let local_artist = norm(&local.artist_names());
            let cand_artist = norm(&c.artist_names());
            if !local_artist.is_empty()
                && local_artist != "未知歌手"
                && (cand_artist.contains(&local_artist) || local_artist.contains(&cand_artist))
            {
                score += 30;
            }
            if local.duration_ms > 0 && c.duration_ms > 0 {
                let diff = local.duration_ms.abs_diff(c.duration_ms);
                if diff <= 3_000 {
                    score += 20;
                } else if diff <= 12_000 {
                    score += 8;
                } else if diff > 45_000 {
                    score -= 25;
                }
            }
            score
        })
        .filter(|c| {
            let cname = norm(&c.name);
            cname == target_name || cname.contains(&target_name) || target_name.contains(&cname)
        })
}

/// Stricter cross-platform matcher used to upgrade line-level LRC lyrics to
/// word-by-word QRC/YRC: requires matching title, artist (when known), version
/// flags (live/instrumental/remix), and close duration (<= 5s) so syllable
/// timestamps stay accurately synced with the playing audio.
/// A lyrics source for `target` on another platform: a strict match, or the
/// exact same title with a duration within two seconds (catches artist names
/// written differently, e.g. 周杰倫 / 周杰伦 / Jay Chou).
pub fn pick_lyric_fallback<'a>(target: &Track, candidates: &'a [Track]) -> Option<&'a Track> {
    if let Some(t) = pick_strict_lyric_match(target, candidates) {
        return Some(t);
    }
    if target.duration_ms == 0 {
        return None;
    }
    let norm = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(|c| c.to_lowercase())
            .collect::<String>()
    };
    let name = norm(&target.name);
    candidates.iter().find(|c| {
        norm(&c.name) == name
            && c.duration_ms > 0
            && c.duration_ms.abs_diff(target.duration_ms) <= 2_000
    })
}

/// Platforms tried, in order, for a track its own platform can't play.
pub const SUBSTITUTE_ORDER: [ProviderId; 2] = [ProviderId::NetEase, ProviderId::Bilibili];

/// The same recording of `target` on one of `providers`, with a full-length
/// stream: same title, artist, version and duration (within 5 s).
pub async fn find_substitute(
    target: &Track,
    providers: Vec<(ProviderId, Arc<dyn MusicProvider>)>,
    quality: Quality,
) -> Option<(Track, PlaybackRoute)> {
    const TOTAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
    const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);
    if target.duration_ms == 0 {
        return None;
    }
    let deadline = tokio::time::Instant::now() + TOTAL_TIMEOUT;
    let query = match target.artists.first() {
        Some(a) => format!("{} {}", target.name, a.name),
        None => target.name.clone(),
    };
    for (pid, provider) in providers {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            log::debug!("substitute lookup timed out before {}", pid.name());
            break;
        }
        let step_budget = CALL_TIMEOUT.min(deadline - now);
        let Ok(Ok(page)) = tokio::time::timeout(
            step_budget,
            provider.search(&query, SearchKind::Tracks, 0, 10),
        )
        .await
        else {
            continue;
        };
        let SearchResults::Tracks(found) = page.results else {
            continue;
        };
        let mut matches: Vec<&Track> = found
            .iter()
            .filter(|c| c.duration_ms > 0)
            .filter(|c| pick_strict_lyric_match(target, std::slice::from_ref(*c)).is_some())
            .collect();
        // Tracks that don't need a VIP account first.
        matches.sort_by_key(|c| c.vip);
        for cand in matches.into_iter().take(3) {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let step_budget = CALL_TIMEOUT.min(deadline - now);
            let Ok(result) = tokio::time::timeout(step_budget, provider.stream(cand.id(), quality)).await
            else {
                log::debug!("substitute on {}: stream timed out", pid.name());
                continue;
            };
            match result {
                Ok(PlaybackRoute::Stream(info)) if !info.trial => {
                    return Some((cand.clone(), PlaybackRoute::Stream(info)));
                }
                Ok(route @ PlaybackRoute::Delegated(_)) => return Some((cand.clone(), route)),
                Ok(_) => log::debug!("substitute on {}: preview only", pid.name()),
                Err(e) => log::debug!("substitute on {}: {e}", pid.name()),
            }
        }
    }
    None
}

pub fn pick_strict_lyric_match<'a>(target: &Track, candidates: &'a [Track]) -> Option<&'a Track> {
    let norm = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(|c| c.to_lowercase())
            .collect::<String>()
    };
    let version_flags = |s: &str| -> u8 {
        let low = s.to_lowercase();
        let mut bits = 0u8;
        if low.contains("live") || low.contains("现场") {
            bits |= 1;
        }
        if low.contains("伴奏") || low.contains("instrumental") || low.contains("off vocal") {
            bits |= 2;
        }
        if low.contains("remix")
            || low.contains("dj")
            || low.contains("翻唱")
            || low.contains("cover")
        {
            bits |= 4;
        }
        bits
    };
    let target_name = norm(&target.name);
    let target_artist = norm(&target.artist_names());
    let target_flags = version_flags(&target.name);

    candidates
        .iter()
        .filter(|c| {
            let cname = norm(&c.name);
            if !(cname == target_name
                || cname.starts_with(&target_name)
                || target_name.starts_with(&cname))
            {
                return false;
            }
            if version_flags(&c.name) != target_flags {
                return false;
            }
            if target.duration_ms > 0
                && c.duration_ms > 0
                && target.duration_ms.abs_diff(c.duration_ms) > 5_000
            {
                return false;
            }
            if !target_artist.is_empty() && target_artist != "未知歌手" {
                let cand_artist = norm(&c.artist_names());
                let any_artist_match = target.artists.iter().any(|ta| {
                    let tn = norm(&ta.name);
                    !tn.is_empty() && (cand_artist.contains(&tn) || tn.contains(&cand_artist))
                });
                if !any_artist_match {
                    return false;
                }
            }
            true
        })
        .max_by_key(|c| {
            let mut score = 0i32;
            let cname = norm(&c.name);
            if cname == target_name {
                score += 60;
            } else {
                score += 20;
            }
            if target.duration_ms > 0 && c.duration_ms > 0 {
                let diff = target.duration_ms.abs_diff(c.duration_ms);
                score += 20 - (diff / 250) as i32;
            }
            score
        })
}

pub fn serialize_lyrics_lrc(lyrics: &Lyrics) -> (String, Option<String>) {
    let fmt_stamp = |ms: u64| {
        let mins = ms / 60_000;
        let secs = (ms % 60_000) / 1000;
        let centis = (ms % 1000) / 10;
        format!("[{mins:02}:{secs:02}.{centis:02}]")
    };
    let mut lrc = String::new();
    let mut tr = String::new();
    for line in &lyrics.lines {
        let stamp = fmt_stamp(line.time_ms);
        lrc.push_str(&stamp);
        lrc.push_str(&line.text);
        lrc.push('\n');
        if let Some(t) = &line.translation {
            tr.push_str(&stamp);
            tr.push_str(t);
            tr.push('\n');
        }
    }
    let tr_opt = (!tr.is_empty()).then_some(tr);
    (lrc, tr_opt)
}

#[cfg(test)]
mod tests {
    use mono_core::{Album, Artist, Lyrics, ProviderId, Track, TrackKey};

    use super::{
        pick_best_online_match, pick_lyric_fallback, pick_strict_lyric_match, serialize_lyrics_lrc,
    };

    fn track(id: &str, name: &str, artist: &str, duration_ms: u64) -> Track {
        Track {
            key: TrackKey {
                provider: ProviderId::NetEase,
                id: id.into(),
            },
            name: name.into(),
            alias: None,
            artists: if artist.is_empty() {
                Vec::new()
            } else {
                vec![Artist {
                    id: String::new(),
                    name: artist.into(),
                }]
            },
            album: Album {
                id: String::new(),
                name: String::new(),
                cover_url: None,
            },
            duration_ms,
            vip: false,
        }
    }

    #[test]
    fn strict_lyric_match_rejects_version_mismatch_and_duration_drift() {
        let target = track("0", "晴天", "周杰伦", 269_000);
        let candidates = vec![
            track("1", "晴天 (Live)", "周杰伦", 269_000),
            track("2", "晴天 (伴奏)", "周杰伦", 269_000),
            track("3", "晴天 (Remix)", "周杰伦", 269_000),
            track("4", "晴天", "周杰伦", 280_000), // > 5s drift
            track("5", "晴天", "周杰伦", 271_000), // 2s drift
            track("6", "晴天", "周杰伦", 269_200), // 0.2s drift (best)
        ];
        let matched = pick_strict_lyric_match(&target, &candidates).expect("should match");
        assert_eq!(matched.id(), "6");
    }

    #[test]
    fn lyric_fallback_accepts_same_title_within_2s_when_artist_script_differs() {
        let target = track("0", "Mojito", "Jay Chou", 185_000);
        let far = vec![track("1", "Mojito", "周杰伦", 188_000)];
        assert!(pick_strict_lyric_match(&target, &far).is_none());
        assert!(pick_lyric_fallback(&target, &far).is_none());

        let close = vec![track("2", "Mojito", "周杰伦", 186_500)];
        let matched = pick_lyric_fallback(&target, &close).expect("fallback within 2s");
        assert_eq!(matched.id(), "2");

        let zero_dur = track("0", "Mojito", "Jay Chou", 0);
        assert!(pick_lyric_fallback(&zero_dur, &close).is_none());
    }

    #[test]
    fn best_online_match_prefers_exact_title_artist_and_duration() {
        let local = track("l1", "Yellow", "Coldplay", 266_000);
        let candidates = vec![
            track("c1", "Yellow Submarine", "The Beatles", 160_000),
            track("c2", "Yellow", "Coldplay", 267_000),
        ];
        let best = pick_best_online_match(&local, &candidates).expect("match");
        assert_eq!(best.id(), "c2");
    }

    #[test]
    fn serialize_lyrics_lrc_formats_timestamps_and_translations() {
        let lyrics = Lyrics::from_lrc(
            "[01:05.23]First line\n[02:00.05]Second line",
            Some("[01:05.23]第一行"),
        );
        let (lrc, tr) = serialize_lyrics_lrc(&lyrics);
        assert_eq!(lrc, "[01:05.23]First line\n[02:00.05]Second line\n");
        assert_eq!(tr.as_deref(), Some("[01:05.23]第一行\n"));
    }
}
