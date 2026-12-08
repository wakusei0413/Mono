//! Track metadata restoration, lyrics/chapters/qualities loading, and cross-platform lyric upgrade.

use std::sync::Arc;

use gpui_kit::*;
use mono_core::{
    Capability, Lyrics, MusicProvider, ProviderId, SearchKind, SearchResults, Track,
    is_unsupported, now_ms,
};

use super::matching::{pick_lyric_fallback, pick_strict_lyric_match};
use super::{AppState, LYRICS_CACHE_TTL_MS, Load};

impl AppState {
    pub fn adjust_lyric_offset(&mut self, delta_ms: i64, cx: &mut Context<Self>) {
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

    pub fn reset_lyric_offset(&mut self, cx: &mut Context<Self>) {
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

    pub fn toggle_lyric_translation(&mut self, cx: &mut Context<Self>) {
        self.settings.show_lyric_translation = !self.settings.show_lyric_translation;
        self.save_settings();
        cx.notify();
    }

    pub fn toggle_lyric_romaji(&mut self, cx: &mut Context<Self>) {
        self.settings.show_lyric_romaji = !self.settings.show_lyric_romaji;
        self.save_settings();
        cx.notify();
    }

    /// Fetch lyrics, qualities and comments for a restored track without
    /// starting audio playback.
    pub(super) fn restore_track_metadata(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        let token = self.play_token;
        self.lyrics = Load::Loading;
        self.lyric_offset_ms = self.db.load_lyric_offset(&track.key);
        self.load_track_social(token, &track, cx);
        self.load_track_aux(token, &track, cx);
    }

    pub(super) fn load_track_aux(&mut self, token: u64, track: &Track, cx: &mut Context<Self>) {
        self.lyric_offset_ms = self.db.load_lyric_offset(&track.key);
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
                    if this.play_token == token {
                        this.track_qualities = res.ok();
                    }
                },
            );
        }
        {
            let id = track.id().to_string();
            let p_ch = p.clone();
            self.io(
                cx,
                async move { p_ch.chapters(&id).await },
                move |this, res, cx| {
                    if this.play_token == token {
                        this.chapters = res.unwrap_or_default();
                        cx.notify();
                    }
                },
            );
        }
        if track.key.provider != ProviderId::Local
            && let Some(cached) = self.db.load_lyrics(track.key.provider, track.id())
            && !cached.lyrics.is_empty()
        {
            self.lyrics = Load::Ready(cached.lyrics.clone());
            let fresh = now_ms().saturating_sub(cached.updated_at_ms) < LYRICS_CACHE_TTL_MS;
            if cached.has_word_timing || fresh {
                return;
            }
        }
        if !caps.has(Capability::Lyrics) {
            self.load_fallback_lyrics(token, track.clone(), cx);
            return;
        }
        let id = track.id().to_string();
        let track_for_upgrade = track.clone();
        self.io(
            cx,
            async move { p.lyrics(&id).await },
            move |this, res, cx| {
                if this.play_token != token {
                    return;
                }
                match res {
                    Ok(l) => {
                        if l.is_empty()
                            && matches!(
                                track_for_upgrade.key.provider,
                                ProviderId::Bilibili | ProviderId::Spotify | ProviderId::AppleMusic
                            )
                        {
                            this.load_fallback_lyrics(token, track_for_upgrade, cx);
                            return;
                        }
                        if !l.is_empty() && track_for_upgrade.key.provider != ProviderId::Local {
                            let _ = this.db.save_lyrics(
                                track_for_upgrade.key.provider,
                                track_for_upgrade.id(),
                                &l,
                            );
                        }
                        let should_upgrade = !l.has_word_timing()
                            && l.lines.len() >= 3
                            && track_for_upgrade.key.provider != ProviderId::Bilibili;
                        this.lyrics = Load::Ready(l.clone());
                        if should_upgrade {
                            this.maybe_upgrade_word_lyrics(token, track_for_upgrade, l, cx);
                        }
                    }
                    Err(e) if is_unsupported(&e) => {
                        if matches!(
                            track_for_upgrade.key.provider,
                            ProviderId::Spotify | ProviderId::AppleMusic
                        ) {
                            this.load_fallback_lyrics(token, track_for_upgrade, cx);
                        } else {
                            this.lyrics = Load::Ready(Lyrics::default());
                        }
                    }
                    Err(e) => {
                        if !matches!(this.lyrics, Load::Ready(_)) {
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
    fn load_fallback_lyrics(&mut self, token: u64, track: Track, cx: &mut Context<Self>) {
        let candidates: Vec<Arc<dyn MusicProvider>> = [ProviderId::QqMusic, ProviderId::NetEase]
            .into_iter()
            .filter(|pid| *pid != track.key.provider)
            .filter_map(|pid| self.provider(pid))
            .filter(|p| p.capabilities().has(Capability::Lyrics))
            .collect();
        if candidates.is_empty() {
            self.lyrics = Load::Ready(Lyrics::default());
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
                for provider in candidates {
                    let Ok(page) = provider.search(&query, SearchKind::Tracks, 0, 8).await else {
                        continue;
                    };
                    let SearchResults::Tracks(found) = page.results else {
                        continue;
                    };
                    let Some(best) = pick_lyric_fallback(&track, &found) else {
                        continue;
                    };
                    if let Ok(l) = provider.lyrics(best.id()).await
                        && !l.lines.is_empty()
                    {
                        return Ok(l);
                    }
                }
                Ok(Lyrics::default())
            },
            move |this, res, cx| {
                if this.play_token != token {
                    return;
                }
                let lyrics = res.unwrap_or_default();
                if !lyrics.is_empty() && track_provider != ProviderId::Local {
                    let _ = this.db.save_lyrics(track_provider, &track_id, &lyrics);
                }
                this.lyrics = Load::Ready(lyrics);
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
        cx: &mut Context<Self>,
    ) {
        let mut candidates: Vec<Arc<dyn MusicProvider>> = Vec::new();
        for pid in [ProviderId::QqMusic, ProviderId::NetEase] {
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
                    if !upgraded.has_word_timing() {
                        continue;
                    }
                    // Sanity check: line count should be in the same ballpark as the original.
                    if upgraded.lines.len() * 3 < fallback_lyrics.lines.len() {
                        continue;
                    }
                    upgraded.fill_missing_translations(&fallback_lyrics);
                    return Ok(Some(upgraded));
                }
                Ok(None)
            },
            move |this, res, cx| {
                if this.play_token != token {
                    return;
                }
                if let Ok(Some(upgraded)) = res {
                    log::debug!(
                        "upgraded lyrics to word-by-word ({} lines)",
                        upgraded.lines.len()
                    );
                    if track_provider != ProviderId::Local {
                        let _ = this.db.save_lyrics(track_provider, &track_id, &upgraded);
                    }
                    this.lyrics = Load::Ready(upgraded);
                    cx.notify();
                }
            },
        );
    }
}
