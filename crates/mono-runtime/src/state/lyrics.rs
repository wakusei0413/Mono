//! Track metadata restoration, lyrics/chapters/qualities loading, and cross-platform lyric upgrade.

use std::sync::Arc;

use super::Events;
use mono_core::{
    Capability, Lyrics, MusicProvider, ProviderId, SearchKind, SearchResults, Track,
    is_unsupported, now_ms,
};

use super::matching::{pick_lyric_fallback, pick_strict_lyric_match};
use super::{AppState, LYRICS_CACHE_TTL_MS, Load};

impl AppState {
    /// Another track (or none): what is still on its way for the last one is dropped.
    pub(super) fn reset_lyrics(&mut self, lyrics: Load<Arc<Lyrics>>) {
        self.playback.track_token += 1;
        self.chorus_ms.clear();
        self.lyrics = lyrics;
    }

    /// Try again after the lyrics of the current track failed to load.
    pub fn reload_lyrics(&mut self, cx: &mut Events) {
        if !matches!(self.lyrics, Load::Failed(_)) {
            return;
        }
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        self.lyrics = Load::Loading;
        self.load_lyrics(&track, cx);
        cx.notify();
    }

    /// Whether lyrics are on screen that a failed or empty answer must not replace.
    fn shows_lyrics(&self) -> bool {
        self.lyrics.ready().is_some_and(|l| !l.is_empty())
    }

    fn set_lyrics(&mut self, lyrics: Lyrics) {
        self.chorus_ms = chorus_starts(&lyrics);
        self.lyrics = Load::Ready(Arc::new(lyrics));
    }

    pub fn adjust_lyric_offset(&mut self, delta_ms: i64, cx: &mut Events) {
        let Some(key) = self.queue.current().map(|t| t.key.clone()) else {
            return;
        };
        let next = (self.lyric_offset_ms + delta_ms).clamp(-30_000, 30_000);
        if next == self.lyric_offset_ms {
            return;
        }
        self.lyric_offset_ms = next;
        let _ = self.db.save_lyric_offset(&key, next);
        cx.notify();
    }

    pub fn reset_lyric_offset(&mut self, cx: &mut Events) {
        let Some(key) = self.queue.current().map(|t| t.key.clone()) else {
            return;
        };
        if self.lyric_offset_ms == 0 {
            return;
        }
        self.lyric_offset_ms = 0;
        let _ = self.db.save_lyric_offset(&key, 0);
        cx.notify();
    }

    pub fn toggle_lyric_translation(&mut self, cx: &mut Events) {
        self.settings.show_lyric_translation = !self.settings.show_lyric_translation;
        self.save_settings();
        cx.notify();
    }

    pub fn toggle_lyric_romaji(&mut self, cx: &mut Events) {
        self.settings.show_lyric_romaji = !self.settings.show_lyric_romaji;
        self.save_settings();
        cx.notify();
    }

    /// Fetch lyrics, qualities and comments for a restored track without
    /// starting audio playback.
    pub(super) fn restore_track_metadata(&mut self, cx: &mut Events) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        self.reset_lyrics(Load::Loading);
        self.load_track_social(&track, cx);
        self.load_track_aux(&track, cx);
    }

    pub(super) fn load_track_aux(&mut self, track: &Track, cx: &mut Events) {
        self.lyric_offset_ms = self.db.load_lyric_offset(&track.key);
        self.load_lyrics(track, cx);
        let token = self.playback.track_token;
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        let caps = p.capabilities();
        if caps.has(Capability::Qualities) {
            let id = track.id().to_string();
            let p_q = p.clone();
            self.io(
                cx,
                async move { p_q.track_qualities(&id).await },
                move |this, res, _| {
                    if this.playback.track_token == token {
                        this.track_qualities = res.ok();
                    }
                },
            );
        }
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.chapters(&id).await },
            move |this, res, cx| {
                if this.playback.track_token == token {
                    this.chapters = res.unwrap_or_default();
                    cx.notify();
                }
            },
        );
    }

    fn load_lyrics(&mut self, track: &Track, cx: &mut Events) {
        let token = self.playback.track_token;
        if track.key.provider != ProviderId::LOCAL
            && let Some(cached) = self.db.load_lyrics(track.key.provider, track.id())
            && !cached.lyrics.is_empty()
        {
            self.set_lyrics(cached.lyrics.clone());
            let fresh = now_ms().saturating_sub(cached.updated_at_ms) < LYRICS_CACHE_TTL_MS;
            if cached.has_word_timing || fresh {
                return;
            }
        }
        let provider = self
            .provider(track.key.provider)
            .filter(|p| p.capabilities().has(Capability::Lyrics));
        let Some(p) = provider else {
            self.load_fallback_lyrics(token, track.clone(), cx);
            return;
        };
        let id = track.id().to_string();
        let platform = track.key.provider.platform();
        let track_for_upgrade = track.clone();
        self.io(
            cx,
            async move { p.lyrics(&id).await },
            move |this, res, cx| {
                if this.playback.track_token != token {
                    return;
                }
                match res {
                    Ok(l) => {
                        if l.is_empty() && platform.is_some_and(|p| p.borrows_lyrics) {
                            this.load_fallback_lyrics(token, track_for_upgrade, cx);
                            return;
                        }
                        if l.is_empty() && this.shows_lyrics() {
                            return;
                        }
                        if !l.is_empty() && track_for_upgrade.key.provider != ProviderId::LOCAL {
                            let _ = this.db.save_lyrics(
                                track_for_upgrade.key.provider,
                                track_for_upgrade.id(),
                                &l,
                            );
                        }
                        let should_upgrade = !l.has_word_timing()
                            && l.lines.len() >= 3
                            && !platform.is_some_and(|p| p.lyrics_are_subtitles);
                        this.set_lyrics(l.clone());
                        if should_upgrade {
                            this.maybe_upgrade_word_lyrics(token, track_for_upgrade, l, cx);
                        }
                    }
                    Err(e) if is_unsupported(&e) => {
                        if platform.is_some_and(|p| p.borrows_lyrics) {
                            this.load_fallback_lyrics(token, track_for_upgrade, cx);
                        } else if !this.shows_lyrics() {
                            this.set_lyrics(Lyrics::default());
                        }
                    }
                    Err(e) => {
                        if !this.shows_lyrics() {
                            this.lyrics = Load::Failed(e.to_string());
                        }
                    }
                }
            },
        );
    }

    /// For platforms without lyrics (Spotify), look the song up on a platform
    /// that has them and only accept a confident match (same title, and the
    /// same artist or a duration within two seconds).
    fn load_fallback_lyrics(&mut self, token: u64, track: Track, cx: &mut Events) {
        let candidates: Vec<Arc<dyn MusicProvider>> = lyrics_lenders()
            .filter(|pid| *pid != track.key.provider)
            .filter_map(|pid| self.provider(pid))
            .filter(|p| p.capabilities().has(Capability::Lyrics))
            .collect();
        if candidates.is_empty() {
            if !self.shows_lyrics() {
                self.set_lyrics(Lyrics::default());
            }
            return;
        }
        let query = match track.artists.first() {
            Some(a) => format!("{} {}", track.name, a.name),
            None => track.name.clone(),
        };
        let track_provider = track.key.provider;
        let track_id = track.key.id.clone();
        self.io(
            cx,
            async move {
                let mut failed = None;
                for provider in candidates {
                    let page = match provider.search(&query, SearchKind::Tracks, 0, 8).await {
                        Ok(page) => page,
                        Err(e) => {
                            failed = Some(e);
                            continue;
                        }
                    };
                    let SearchResults::Tracks(found) = page.results else {
                        continue;
                    };
                    let Some(best) = pick_lyric_fallback(&track, &found) else {
                        continue;
                    };
                    match provider.lyrics(best.id()).await {
                        Ok(l) if !l.is_empty() => return Ok(l),
                        Ok(_) => {}
                        Err(e) => failed = Some(e),
                    }
                }
                // Nobody has them, unless somebody could not be asked.
                failed.map_or_else(|| Ok(Lyrics::default()), Err)
            },
            move |this, res, cx| {
                if this.playback.track_token != token {
                    return;
                }
                match res {
                    Ok(lyrics) if !lyrics.is_empty() => {
                        if track_provider != ProviderId::LOCAL {
                            let _ = this.db.save_lyrics(track_provider, &track_id, &lyrics);
                        }
                        this.set_lyrics(lyrics);
                    }
                    // Older lyrics from the cache are better than none.
                    _ if this.shows_lyrics() => {}
                    Ok(none) => this.set_lyrics(none),
                    Err(e) => this.lyrics = Load::Failed(e.to_string()),
                }
                cx.notify();
            },
        );
    }

    /// When the track's own provider only returned line-level LRC, silently look
    /// up word-by-word lyrics (QRC / YRC) on another available provider so songs
    /// still get smooth Apple Music-style syllable sweeps.
    fn maybe_upgrade_word_lyrics(
        &mut self,
        token: u64,
        track: Track,
        original: Lyrics,
        cx: &mut Events,
    ) {
        let mut candidates: Vec<Arc<dyn MusicProvider>> = Vec::new();
        for pid in lyrics_lenders() {
            if pid == track.key.provider {
                continue;
            }
            if let Some(p) = self.provider(pid)
                && p.capabilities().has(Capability::Lyrics)
            {
                candidates.push(p);
            }
        }
        if candidates.is_empty() {
            return;
        }
        let artist = track.artist_names();
        let query = if artist.is_empty() || artist == "未知歌手" || artist == "未知创作者"
        {
            track.name.clone()
        } else {
            format!("{} {}", track.name, artist)
        };
        let track_provider = track.key.provider;
        let track_id = track.key.id.clone();
        let fallback_lyrics = original;
        self.io(
            cx,
            async move {
                for provider in candidates {
                    let Ok(page) = provider.search(&query, SearchKind::Tracks, 0, 6).await else {
                        continue;
                    };
                    let SearchResults::Tracks(found) = page.results else {
                        continue;
                    };
                    let Some(best) = pick_strict_lyric_match(&track, &found) else {
                        continue;
                    };
                    let Ok(mut upgraded) = provider.lyrics(best.id()).await else {
                        continue;
                    };
                    // Timed lines are already better than text without any timing.
                    if !upgraded.has_word_timing()
                        && (fallback_lyrics.is_synced() || !upgraded.is_synced())
                    {
                        continue;
                    }
                    // Sanity check: line count should be in the same ballpark as the original.
                    if upgraded.lines.len() * 3 < fallback_lyrics.lines.len() {
                        continue;
                    }
                    // The track's own lyrics know when this recording is sung.
                    if !upgraded.align_to(&fallback_lyrics) {
                        log::debug!("word-by-word lyrics belong to another recording");
                        continue;
                    }
                    upgraded.fill_missing_translations(&fallback_lyrics);
                    return Ok(Some(upgraded));
                }
                Ok(None)
            },
            move |this, res, cx| {
                if this.playback.track_token != token {
                    return;
                }
                if let Ok(Some(upgraded)) = res {
                    log::debug!("upgraded lyrics ({} lines)", upgraded.lines.len());
                    if track_provider != ProviderId::LOCAL {
                        let _ = this.db.save_lyrics(track_provider, &track_id, &upgraded);
                    }
                    this.set_lyrics(upgraded);
                    cx.notify();
                }
            },
        );
    }
}

/// Platforms whose lyrics may be used for the same song on another one.
fn lyrics_lenders() -> impl Iterator<Item = ProviderId> {
    let all = crate::online::platforms().into_iter();
    all.filter(|id| id.platform().is_some_and(|p| p.lends_lyrics))
}

// Prefer explicit labels, then find repeated three-line phrases.
fn chorus_starts(lyrics: &Lyrics) -> Vec<u64> {
    if !lyrics.is_synced() {
        return Vec::new();
    }
    let mut labels = Vec::new();
    let mut lines = Vec::new();
    for line in &lyrics.lines {
        let text: String = line
            .text
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        let label = text.trim_end_matches(|c: char| c.is_ascii_digit());
        if matches!(label, "chorus" | "refrain" | "副歌" | "サビ") {
            labels.push(line.time_ms);
        } else if !text.is_empty() {
            lines.push((line.time_ms, text));
        }
    }
    if !labels.is_empty() {
        labels.sort_unstable();
        labels.dedup();
        return labels;
    }
    let mut phrases = std::collections::HashMap::new();
    for (i, w) in lines.windows(3).enumerate() {
        if w[0].0 < w[1].0
            && w[1].0 < w[2].0
            && w[2].0 - w[0].0 <= 20_000
            && w[0].1 != w[1].1
            && w[1].1 != w[2].1
        {
            phrases
                .entry((&w[0].1, &w[1].1, &w[2].1))
                .or_insert_with(Vec::new)
                .push(i);
        }
    }
    let mut starts = Vec::new();
    for indices in phrases.values() {
        let first = indices[0];
        let last = indices[indices.len() - 1];
        if last >= first + 3 && lines[last].0.saturating_sub(lines[first].0) >= 20_000 {
            starts.extend(indices.iter().copied());
        }
    }
    starts.sort_unstable();
    // Adjacent matching windows belong to the same passage.
    let mut times = Vec::new();
    let mut previous = None;
    for i in starts {
        let ms = lines[i].0;
        if previous.is_none_or(|j| i > j + 1)
            && times.last().is_none_or(|&t| ms.saturating_sub(t) >= 20_000)
        {
            times.push(ms);
        }
        previous = Some(i);
    }
    times
}

#[cfg(test)]
mod chorus_tests {
    use super::{Lyrics, chorus_starts};

    #[test]
    fn repeated_passage_has_one_dot_per_occurrence() {
        let lyrics = Lyrics::from_lrc(
            "[00:10]Hello!\n[00:13]World\n[00:16]Again\n[00:19]End\n[00:45]hello\n[00:48]World\n[00:51]Again\n[00:54]End",
            None,
        );
        assert_eq!(chorus_starts(&lyrics), [10000, 45000]);
    }

    #[test]
    fn labels_and_unmatched_lines() {
        let lyrics = Lyrics::from_lrc("[00:12]副歌\n[00:45]Chorus 2", None);
        assert_eq!(chorus_starts(&lyrics), [12000, 45000]);
        assert!(chorus_starts(&Lyrics::from_lrc("[00:10]A\n[00:12]B\n[00:15]C", None)).is_empty());
    }
}
