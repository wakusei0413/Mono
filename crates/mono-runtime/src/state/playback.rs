//! Playback control, queue management, radio/autoplay, stream loading, substitute fallback, and ticker.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::Events;
use mono_audio::{
    CachedAudioMeta, DEFAULT_PREFETCH_BYTES, LoadRequest, PlaybackBackend, PlaybackEvent,
    PlaybackState, Playhead, PrefetchRequest, Status,
};
use mono_core::{
    BackendKind, Capability, DelegatedPlayback, MusicProvider, PlayMode, PlayQueue, PlaybackRoute,
    ProviderId, SearchKind, SearchPage, SearchResults, StreamSource, Track, TrackKey,
    db::SavedPosition, now_ms,
};
use rust_i18n::t;

use super::matching::find_substitute;
use super::{
    AppEvent, AppState, CommentView, Load, LoadKind, LocalTakeoverInfo, NowTab,
    PLAYBACK_SAVE_INTERVAL, PREFETCH_REMAINING, PREFETCH_RETRY, PrefetchedStream, QueuedNextTrack,
    RADIO_RETRY, RESUME_DONE_PERCENT, RESUME_MIN_MS, RadioSession, Route, SleepTimer,
};

#[cfg(test)]
use crate::progress::RESUME_WINDOW_MS;
use crate::progress::{reached_end, resume_is_fresh};

enum SubstituteOutcome {
    LxSource {
        source_name: String,
        stream: StreamSource,
    },
    Platform {
        alt: Track,
        route: PlaybackRoute,
    },
    None,
}

impl AppState {
    fn playback_position(&self) -> SavedPosition {
        SavedPosition {
            position_ms: self.status.position.as_millis() as u64,
            duration_ms: self.status.duration.as_millis() as u64,
            updated_at_ms: self.playback.position_updated_at_ms,
        }
    }

    fn remember_track_position(&mut self, key: TrackKey, position: SavedPosition) {
        if let Err(e) = self.db.save_track_position(key.provider, &key.id, position) {
            log::warn!("save track position failed: {e}");
        }
        self.playback.track_positions.insert(key, position);
    }

    /// Record a play or seek, keeping an expired marker through a restart.
    fn record_current_position(&mut self) {
        let Some(track) = self.queue.current() else {
            return;
        };
        self.playback.position_updated_at_ms = now_ms();
        let mut position = self.playback_position();
        position.duration_ms = position.duration_ms.max(track.duration_ms);
        if reached_end(position)
            || (position.position_ms < RESUME_MIN_MS && self.playback.expired_position_ms.is_none())
        {
            self.clear_current_position();
        } else if position.position_ms >= RESUME_MIN_MS {
            self.remember_track_position(track.key.clone(), position);
        }
    }

    pub(super) fn record_playing_position(&mut self) {
        if self.status.state == PlaybackState::Playing {
            self.record_current_position();
        }
    }

    fn clear_current_position(&mut self) {
        self.playback.expired_position_ms = None;
        let Some(track) = self.queue.current() else {
            return;
        };
        let key = track.key.clone();
        if self.playback.track_positions.remove(&key).is_some()
            && let Err(e) = self.db.clear_track_position(key.provider, &key.id)
        {
            log::warn!("clear track position failed: {e}");
        }
    }

    fn saved_track_position(&self) -> Option<SavedPosition> {
        let track = self.queue.current()?;
        let mut saved = *self.playback.track_positions.get(&track.key)?;
        saved.duration_ms = saved.duration_ms.max(track.duration_ms);
        (saved.position_ms >= RESUME_MIN_MS && !reached_end(saved)).then_some(saved)
    }

    pub(super) fn restore_playback_position(&mut self) {
        self.playback.expired_position_ms = self
            .saved_track_position()
            .filter(|saved| !resume_is_fresh(saved.updated_at_ms, now_ms()))
            .map(|saved| saved.position_ms);
        self.expire_paused_position();
    }

    fn expire_paused_position(&mut self) -> bool {
        if self.status.state != PlaybackState::Paused
            || self.status.position.is_zero()
            || resume_is_fresh(self.playback.position_updated_at_ms, now_ms())
        {
            return false;
        }
        let position = self.playback_position();
        if position.position_ms >= RESUME_MIN_MS
            && !reached_end(position)
            && let Some(track) = self.queue.current()
        {
            self.playback.expired_position_ms = Some(position.position_ms);
            // Older queue snapshots can exist without a per-track position.
            if self
                .playback
                .track_positions
                .get(&track.key)
                .is_none_or(|saved| saved.updated_at_ms < position.updated_at_ms)
            {
                self.remember_track_position(track.key.clone(), position);
            }
        }
        self.current_substitute = None;
        self.playback.current_substitute_track = None;
        self.playback.play_token += 1;
        self.clear_prefetch();
        if self.playback.loaded_generation.take().is_some() {
            self.backend().stop();
        }
        self.playback.current_stream = None;
        self.status.position = Duration::ZERO;
        self.status.buffered = 0.0;
        self.playback.position_updated_at_ms = 0;
        true
    }

    pub fn expired_progress_fraction(&self) -> Option<f32> {
        let position_ms = self.playback.expired_position_ms?;
        let duration_ms = self.status.duration.as_millis() as u64;
        (position_ms > self.status.position.as_millis() as u64 && position_ms < duration_ms)
            .then(|| position_ms as f32 / duration_ms as f32)
    }

    /// Saved listening progress for `key` as an integer percentage `1..=94`,
    /// when the track has an unfinished resume point.
    pub fn track_progress_pct(&self, key: &TrackKey) -> Option<u8> {
        let saved = self.playback.track_positions.get(key)?;
        let (pos_ms, dur_ms) = (saved.position_ms, saved.duration_ms);
        if pos_ms < RESUME_MIN_MS || dur_ms == 0 {
            return None;
        }
        let pct = (pos_ms.saturating_mul(100) / dur_ms).min(100);
        if pct == 0 || pct >= RESUME_DONE_PERCENT {
            None
        } else {
            Some(pct as u8)
        }
    }

    /// Persist both the full playback queue and progress (call when queue
    /// contents, order, cursor, or mode change).
    pub(super) fn save_playback_queue(&mut self) {
        self.playback.last_playback_save = Instant::now();
        self.playback.queue_dirty = false;
        if self.queue.is_empty() {
            if let Err(e) = self.db.clear_playback() {
                log::warn!("clear playback queue failed: {e}");
            }
            return;
        }
        if let Err(e) = self
            .db
            .save_playback_full(&self.queue, self.playback_position())
        {
            log::warn!("save playback queue failed: {e}");
        }
    }

    /// Persist the playhead and its activity time. Queue edits and shutdown
    /// while paused keep that time intact.
    pub fn save_playback(&mut self) {
        self.playback.last_playback_save = Instant::now();
        if self.queue.is_empty() {
            self.playback.queue_dirty = false;
            if let Err(e) = self.db.clear_playback() {
                log::warn!("clear playback failed: {e}");
            }
            return;
        }
        self.record_playing_position();
        if self.playback.queue_dirty {
            self.save_playback_queue();
            return;
        }
        if !self
            .db
            .save_playback_position(self.playback_position())
            .unwrap_or(false)
        {
            self.save_playback_queue();
        }
    }

    pub fn adjust_volume(&mut self, delta: f32, cx: &mut Events) {
        self.set_volume(self.settings.volume + delta, cx);
    }

    // --------------------------------------------------------------- playback

    pub fn current_track(&self) -> Option<&Track> {
        self.queue.current()
    }

    pub fn current_stream_telemetry(&self) -> Option<&StreamSource> {
        self.playback.current_stream.as_ref()
    }

    pub fn is_playing(&self) -> bool {
        matches!(
            self.status.state,
            PlaybackState::Playing | PlaybackState::Loading
        )
    }

    /// Where the current track is at this moment; `status` can be a tick old.
    pub fn playhead(&self) -> Playhead {
        let status = self.backend().status();
        if self.playback.loaded_generation == Some(status.generation) {
            self.backend().playhead()
        } else {
            Playhead {
                position: self.status.position,
                starts_in: Duration::ZERO,
            }
        }
    }

    /// Play a route's tracks now, or as soon as they finish loading.
    pub fn play_route_when_ready(&mut self, route: Route, cx: &mut Events) {
        if let Route::Search(keyword) = &route {
            if let Load::Ready(SearchPage {
                results: SearchResults::Tracks(tracks),
                ..
            }) = self.search_result(keyword, SearchKind::Tracks)
            {
                self.play_list(&tracks, 0, cx);
            } else {
                self.playback.autoplay_route = Some(route.clone());
            }
            return;
        }
        if let Some(Load::Ready(page)) = self.pages.entries.get(&route).cloned() {
            self.play_list(&page.tracks, 0, cx);
        } else {
            self.playback.autoplay_route = Some(route.clone());
            self.ensure_loaded(&route, false, cx);
        }
    }

    pub fn play_list(&mut self, tracks: &[Track], start: usize, cx: &mut Events) {
        if tracks.is_empty() {
            return;
        }
        // Clicking the track that is already playing just resumes it.
        if let Some(cur) = self.current_track()
            && tracks.get(start).is_some_and(|t| t.key == cur.key)
            && self.queue.len() == tracks.len()
        {
            if !self.is_playing() {
                self.toggle_play(cx);
            }
            return;
        }
        self.record_playing_position();
        self.queue
            .replace(tracks.to_vec(), start.min(tracks.len() - 1));
        self.radio = self.radio_for_list(tracks);
        self.playback.failures = 0;
        self.start_current(cx);
    }

    /// Play files the user opened, replacing the queue.
    pub(super) fn play_opened(&mut self, tracks: Vec<Track>, cx: &mut Events) {
        // `play_list` treats a same-sized list as the one already playing, so
        // only use it when nothing would change.
        if tracks.len() == self.queue.len()
            && tracks
                .iter()
                .zip(self.queue.tracks())
                .all(|(a, b)| a.key == b.key)
        {
            self.play_list(&tracks, 0, cx);
            return;
        }
        self.record_playing_position();
        self.queue.replace(tracks, 0);
        self.radio = None;
        self.playback.failures = 0;
        self.start_current(cx);
    }

    pub(super) fn append_opened(&mut self, tracks: Vec<Track>, cx: &mut Events) {
        self.queue.append(tracks);
        self.clear_prefetch();
        self.save_playback_queue();
        cx.notify();
    }

    /// Playing a radio page's tracks keeps the station going.
    fn radio_for_list(&self, tracks: &[Track]) -> Option<RadioSession> {
        let Route::Radio(pid) = self.route else {
            return None;
        };
        let page = self.pages.entries.get(&self.route)?.ready()?;
        (page.tracks.first().map(|t| &t.key) == tracks.first().map(|t| &t.key)).then_some(
            RadioSession {
                provider: pid,
                seed: None,
            },
        )
    }

    /// Start a station of songs similar to `track` (its own platform).
    pub fn start_similar_radio(&mut self, track: Track, cx: &mut Events) {
        let pid = track.key.provider;
        let Some(p) = self.provider(pid) else {
            return;
        };
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.radio(Some(&id)).await },
            move |this, res, cx| match res {
                Ok(similar) if !similar.is_empty() => {
                    let mut list = vec![track.clone()];
                    list.extend(similar.into_iter().filter(|t| t.key != track.key));
                    this.play_list(&list, 0, cx);
                    this.radio = Some(RadioSession {
                        provider: pid,
                        seed: Some(track.id().to_string()),
                    });
                    cx.emit(AppEvent::Notify(
                        t!("state.radio_started", name = track.name).into_owned(),
                    ));
                }
                Ok(_) => cx.emit(AppEvent::Notify(t!("state.radio_empty").into_owned())),
                Err(e) => cx.emit(AppEvent::Error(e.to_string())),
            },
        );
    }

    /// Transitions, springs and everything that moves with the music.
    pub fn set_motion(&mut self, on: bool, cx: &mut Events) {
        self.settings.theme.reduce_motion = !on;
        self.save_settings();
        cx.notify();
    }

    /// The crystal covers.
    pub fn set_visual_effects(&mut self, on: bool, cx: &mut Events) {
        self.settings.theme.advanced_visual_effects = on;
        self.save_settings();
        cx.notify();
    }

    pub fn set_autoplay(&mut self, on: bool, cx: &mut Events) {
        self.settings.autoplay = on;
        self.save_settings();
        cx.notify();
    }

    /// Keep a station going, or continue a finished queue with similar songs
    /// (when autoplay is on): fetch the next batch shortly before the end.
    fn maybe_extend_queue(&mut self, cx: &mut Events) {
        if self.housekeeping.radio_fetching
            || self
                .housekeeping
                .radio_retry_at
                .is_some_and(|t| t > Instant::now())
            || self.queue.mode() == PlayMode::RepeatOne
        {
            return;
        }
        let (Some(pos), Some(current)) = (self.queue.cursor(), self.queue.current().cloned())
        else {
            return;
        };
        let remaining = self.queue.order().len().saturating_sub(pos + 1);
        let (pid, seed) = match &self.radio {
            Some(r) if remaining <= 1 => {
                // Similar-song stations re-seed from the newest track of
                // their platform so they drift instead of repeating.
                let seed = r.seed.as_ref().map(|s| {
                    self.queue
                        .tracks()
                        .iter()
                        .rev()
                        .find(|t| t.key.provider == r.provider)
                        .map(|t| t.id().to_string())
                        .unwrap_or_else(|| s.clone())
                });
                (r.provider, seed)
            }
            None if self.settings.autoplay
                && remaining == 0
                && self
                    .provider_caps(current.key.provider)
                    .has(Capability::Radio) =>
            {
                (current.key.provider, Some(current.id().to_string()))
            }
            _ => return,
        };
        let Some(p) = self.provider(pid) else {
            return;
        };
        self.housekeeping.radio_fetching = true;
        let continuing = self.radio.is_none();
        self.io(
            cx,
            async move { p.radio(seed.as_deref()).await.map(|t| (t, seed)) },
            move |this, res, cx| {
                this.housekeeping.radio_fetching = false;
                let added = match res {
                    Ok((tracks, seed)) => {
                        let added = this.queue.append(tracks);
                        if added > 0 && continuing {
                            this.radio = Some(RadioSession {
                                provider: pid,
                                seed,
                            });
                        }
                        added
                    }
                    Err(e) => {
                        log::warn!("radio batch from {} failed: {e}", pid.name());
                        0
                    }
                };
                if added == 0 {
                    this.housekeeping.radio_retry_at = Some(Instant::now() + RADIO_RETRY);
                } else {
                    this.housekeeping.radio_retry_at = None;
                    this.clear_prefetch();
                    this.save_playback_queue();
                    cx.notify();
                }
            },
        );
    }

    pub fn play_shuffled(&mut self, tracks: &[Track], cx: &mut Events) {
        if tracks.is_empty() {
            return;
        }
        self.set_mode(PlayMode::Shuffle, cx);
        let start = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0))
            % tracks.len();
        self.record_playing_position();
        self.queue.replace(tracks.to_vec(), start);
        self.radio = self.radio_for_list(tracks);
        self.playback.failures = 0;
        self.start_current(cx);
    }

    pub fn play_queue_index(&mut self, index: usize, cx: &mut Events) {
        self.record_playing_position();
        if self.queue.jump_to(index).is_some() {
            self.playback.failures = 0;
            self.start_current(cx);
        }
    }

    /// Insert `track` right after the current song (or start playing it if the
    /// queue is empty).
    pub fn play_next(&mut self, track: Track, cx: &mut Events) {
        if self.queue.is_empty() {
            self.play_list(&[track], 0, cx);
            return;
        }
        self.queue.enqueue_next(track);
        self.clear_prefetch();
        self.save_playback_queue();
        cx.emit(AppEvent::Notify(t!("state.play_next_added").into_owned()));
        cx.notify();
    }

    pub fn remove_from_queue(&mut self, index: usize, cx: &mut Events) {
        let was_current = self.queue.current_index() == Some(index);
        if was_current {
            self.record_playing_position();
        }
        self.queue.remove(index);
        self.clear_prefetch();
        if was_current {
            if self.queue.current().is_some() {
                self.start_current(cx);
            } else {
                self.stop_playback();
                self.save_playback_queue();
            }
        } else {
            self.save_playback_queue();
        }
        cx.notify();
    }

    /// Drag-and-drop reordering in the queue card.
    pub fn move_in_queue(&mut self, from: usize, to: usize, cx: &mut Events) {
        if from == to {
            return;
        }
        self.queue.move_track(from, to);
        self.clear_prefetch();
        self.save_playback_queue();
        cx.notify();
    }

    pub fn clear_queue(&mut self, cx: &mut Events) {
        self.record_playing_position();
        self.queue.clear();
        self.radio = None;
        self.clear_prefetch();
        self.stop_playback();
        self.save_playback_queue();
        cx.notify();
    }

    /// Bring back a queue that was cleared, where it was.
    pub fn restore_queue(
        &mut self,
        queue: PlayQueue,
        at: Duration,
        autoplay: bool,
        cx: &mut Events,
    ) {
        self.queue = queue;
        self.load_current(at, autoplay, LoadKind::Fresh, cx);
        self.save_playback_queue();
        cx.notify();
    }

    /// The engine playing the current track.
    pub(super) fn backend(&self) -> &dyn PlaybackBackend {
        self.playback
            .backends
            .iter()
            .find(|b| b.kind() == self.playback.active_backend)
            .unwrap_or(&self.playback.backends[0])
            .as_ref()
    }

    /// The current track plays in an external official player, not Mono's engine.
    pub fn on_official_player(&self) -> bool {
        self.playback.active_backend != BackendKind::Engine
    }

    fn backend_for(&self, kind: BackendKind) -> Option<Arc<dyn PlaybackBackend>> {
        self.playback
            .backends
            .iter()
            .find(|b| b.kind() == kind)
            .cloned()
    }

    pub(super) fn stop_playback(&mut self) {
        self.playback.listening.finish(&self.db, "stopped");
        self.clear_prefetch();
        self.backend().stop();
        self.playback.current_stream = None;
        self.current_takeover = None;
        self.playback.bypass_local_takeover = None;
        self.current_substitute = None;
        self.playback.current_substitute_track = None;
        self.playback.play_token += 1;
        self.playback.loaded_generation = None;
        self.playback.position_updated_at_ms = 0;
        self.playback.expired_position_ms = None;
        self.status = Status::default();
        self.lyrics = Load::Idle;
        self.chapters.clear();
    }

    pub fn next(&mut self, cx: &mut Events) {
        self.record_playing_position();
        if self.queue.advance(false).is_some() {
            self.start_current(cx);
        }
    }

    pub fn previous(&mut self, cx: &mut Events) {
        // Like most players: restart the song if we are a few seconds in.
        if crate::restart_on_previous(self.status.position) {
            self.seek(Duration::ZERO, cx);
            return;
        }
        self.record_playing_position();
        if self.queue.back().is_some() {
            self.start_current(cx);
        }
    }

    pub fn play(&mut self, cx: &mut Events) {
        if !self.is_playing() {
            self.toggle_play(cx);
        }
    }

    pub fn pause(&mut self, cx: &mut Events) {
        if self.is_playing() {
            self.toggle_play(cx);
        }
    }

    pub fn toggle_play(&mut self, cx: &mut Events) {
        match self.status.state {
            PlaybackState::Playing | PlaybackState::Loading => {
                self.record_playing_position();
                self.backend().pause();
                self.playback.listening.pause(&self.db);
                self.status.state = PlaybackState::Paused;
                self.save_playback();
            }
            PlaybackState::Paused => {
                self.expire_paused_position();
                // Restored or expired sessions need a new engine load.
                if self.playback.loaded_generation.is_none() && self.queue.current().is_some() {
                    let at = self.status.position;
                    self.load_current(at, true, LoadKind::Resume, cx);
                } else if self.status.buffered < 0.999
                    && self
                        .playback
                        .current_stream
                        .as_ref()
                        .is_some_and(|st| st.expires_within(60_000))
                {
                    // After a long pause the signed URL may be dead before the
                    // download finished: fetch a fresh one and resume in place.
                    let at = self.status.position;
                    self.load_current(at, true, LoadKind::Refresh, cx);
                } else {
                    self.backend().play();
                    self.status.state = PlaybackState::Playing;
                }
            }
            PlaybackState::Idle | PlaybackState::Ended | PlaybackState::Error(_) => {
                if self.queue.current().is_some() {
                    self.start_current(cx);
                } else if let Some(Load::Ready(page)) = self.pages.entries.get(&self.route).cloned()
                {
                    self.play_list(&page.tracks, 0, cx);
                }
            }
        }
        cx.notify();
    }

    pub fn seek(&mut self, to: Duration, cx: &mut Events) {
        if self.playback.loaded_generation.is_some() {
            self.backend().seek(to);
            self.playback.listening.seek(&self.db);
        }
        self.status.position = to;
        if self.status.state != PlaybackState::Playing {
            self.record_current_position();
        }
        self.save_playback();
        cx.notify();
    }

    pub fn skip_by(&mut self, delta_secs: i64, cx: &mut Events) {
        if self.queue.current().is_none() {
            return;
        }
        let cur = self.status.position.as_millis() as i64;
        let max = self.status.duration.as_millis() as i64;
        let next = cur.saturating_add(delta_secs.saturating_mul(1000)).max(0);
        let clamped = if max > 0 { next.min(max) } else { next };
        self.seek(Duration::from_millis(clamped as u64), cx);
    }

    pub fn set_volume(&mut self, v: f32, cx: &mut Events) {
        self.settings.volume = super::sanitize_volume(v);
        for b in &self.playback.backends {
            b.set_volume(self.settings.volume);
        }
        self.save_settings();
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: PlayMode, cx: &mut Events) {
        self.settings.mode = mode;
        self.queue.set_mode(mode);
        self.clear_prefetch();
        self.save_settings();
        self.save_playback_queue();
        cx.notify();
    }

    pub fn cycle_mode(&mut self, cx: &mut Events) {
        let next = self.settings.mode.next();
        self.set_mode(next, cx);
        cx.emit(AppEvent::Notify(next.label().into()));
    }

    pub(super) fn clear_prefetch(&mut self) {
        self.playback.prefetched = None;
        self.playback.prefetching = None;
        self.playback.prefetch_hold = None;
        self.playback.queued_next = None;
        for b in &self.playback.backends {
            b.cancel_prefetch();
            b.clear_next();
        }
    }

    /// Bypass local lossless auto-takeover for the currently playing online track
    /// and reload its original online stream at the current position.
    pub fn play_original_online_stream(&mut self, cx: &mut Events) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        if self.current_takeover.is_none() {
            return;
        }
        self.playback.bypass_local_takeover = Some(track.key.clone());
        self.current_takeover = None;
        let at = self.status.position;
        let autoplay = self.is_playing();
        self.load_current(at, autoplay, LoadKind::Refresh, cx);
    }

    fn build_load_request(
        &self,
        track: &Track,
        info: &StreamSource,
        start_at: Duration,
        autoplay: bool,
        cache_key: Option<String>,
    ) -> LoadRequest {
        let (gain, replay_gain_db) = self.track_gain_pair(Some(info));
        log::debug!(
            "{}: loudness mode {:?}, gain {:?} / {:?} mB -> x{gain:.2}",
            track.name,
            self.settings.replay_gain_mode,
            info.gain_mb,
            info.album_gain_mb
        );
        crate::load_request(
            track,
            info,
            start_at,
            autoplay,
            cache_key,
            gain,
            replay_gain_db,
        )
    }

    fn queue_next_into_engine(
        &mut self,
        next: Track,
        info: StreamSource,
        takeover: Option<LocalTakeoverInfo>,
        cache_key: Option<String>,
    ) {
        if self.playback.active_backend != BackendKind::Engine
            || self.sleep == SleepTimer::AfterTrack
        {
            return;
        }
        let Some(backend) = self.backend_for(BackendKind::Engine) else {
            return;
        };
        let req = self.build_load_request(&next, &info, Duration::ZERO, true, cache_key);
        if let Some(generation) = backend.queue_next(req) {
            log::debug!(
                "pre-queued next track into engine (gen {generation}): {}",
                next.name
            );
            self.playback.queued_next = Some(QueuedNextTrack {
                track: next,
                generation,
                source: info,
                takeover,
            });
        }
    }

    fn try_local_takeover(&self, track: &Track) -> Option<(StreamSource, LocalTakeoverInfo)> {
        if !self.settings.prefer_local_lossless || track.key.provider == ProviderId::LOCAL {
            return None;
        }
        let matched = self.local.find_local_takeover(track, true)?;
        let takeover = LocalTakeoverInfo {
            local_track_id: matched.local_track_id,
            file_path: matched.path,
            format: matched.format,
            quality: matched.quality,
            bitrate: matched.bitrate,
            sample_rate: matched.sample_rate,
            bit_depth: matched.bit_depth,
            channels: matched.channels,
        };
        Some((matched.stream, takeover))
    }

    fn start_current(&mut self, cx: &mut Events) {
        self.playback.position_updated_at_ms = 0;
        self.playback.expired_position_ms = None;
        let mut start_at = Duration::ZERO;
        if let Some(saved) = self.saved_track_position() {
            if resume_is_fresh(saved.updated_at_ms, now_ms()) {
                self.playback.position_updated_at_ms = saved.updated_at_ms;
                start_at = Duration::from_millis(saved.position_ms);
            } else {
                self.playback.expired_position_ms = Some(saved.position_ms);
            }
        }
        self.load_current(start_at, true, LoadKind::Fresh, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn load_into_engine(
        &mut self,
        track: &Track,
        info: StreamSource,
        start_at: Duration,
        autoplay: bool,
        kind: LoadKind,
        cache_key: Option<String>,
        cx: &mut Events,
    ) {
        if info.trial && !matches!(kind, LoadKind::Refresh | LoadKind::Resume) {
            cx.emit(AppEvent::Notify(t!("state.trial_only").into_owned()));
        }
        let wanted = self.settings.quality;
        self.stream_quality = info.quality;
        if kind == LoadKind::QualitySwitch {
            match info.quality {
                Some(got) if got != wanted => cx.emit(AppEvent::Notify(
                    t!(
                        "state.quality_unavailable",
                        quality = wanted.label(),
                        used = got.label()
                    )
                    .into_owned(),
                )),
                _ => cx.emit(AppEvent::Notify(
                    t!("state.quality_switched", quality = wanted.label()).into_owned(),
                )),
            }
        }
        let Some(backend) = self.backend_for(BackendKind::Engine) else {
            return;
        };
        if self.playback.active_backend != BackendKind::Engine {
            self.backend().stop();
            self.playback.active_backend = BackendKind::Engine;
        }
        let req = self.build_load_request(track, &info, start_at, autoplay, cache_key);
        if self.status.duration.is_zero() && !req.duration.is_zero() {
            self.status.duration = req.duration;
        }
        let generation = backend.load(req);
        self.playback.current_stream = Some(info);
        self.playback.loaded_generation = Some(generation);
        self.playback.failures = 0;
    }

    /// Hand the track to an official player (Spotify's embed player).
    fn load_delegated(
        &mut self,
        track: &Track,
        d: DelegatedPlayback,
        start_at: Duration,
        autoplay: bool,
        cx: &mut Events,
    ) {
        let Some(backend) = self.backend_for(d.backend) else {
            let msg = t!("state.playback_unsupported", provider = d.backend.name()).into_owned();
            self.status.state = PlaybackState::Error(msg.clone());
            cx.emit(AppEvent::Error(
                t!("state.track_play_failed", name = track.name, error = msg).into_owned(),
            ));
            return;
        };
        if self.playback.active_backend != d.backend {
            self.backend().stop();
            self.playback.active_backend = d.backend;
        }
        self.stream_quality = None;
        let generation = backend.load(LoadRequest {
            url: d.uri,
            size: None,
            format: None,
            duration: Duration::from_millis(track.duration_ms),
            autoplay,
            start_at,
            headers: Vec::new(),
            range_start: Duration::ZERO,
            range_end: None,
            cache_key: None,
            cache_meta: None,
            gain: 1.0,
            replay_gain_db: None,
            bit_depth: None,
            bitrate_kbps: None,
            decrypt: None,
            body_offset: 0,
        });
        self.playback.current_stream = None;
        self.playback.loaded_generation = Some(generation);
        self.playback.failures = 0;
    }

    /// Resolve and load the current track. `QualitySwitch`, `Refresh`, and
    /// `Resume` keep lyrics / comments and continue from `start_at`.
    pub(super) fn load_current(
        &mut self,
        start_at: Duration,
        autoplay: bool,
        kind: LoadKind,
        cx: &mut Events,
    ) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        if kind == LoadKind::Fresh {
            self.playback.listening.finish(&self.db, "skipped");
            self.current_substitute = None;
            self.playback.current_substitute_track = None;
        } else {
            self.playback.listening.reset_sample();
        }
        self.playback.play_token += 1;
        let token = self.playback.play_token;
        self.playback.loaded_generation = None;
        self.playback.prefetching = None;
        self.playback.queued_next = None;
        for b in &self.playback.backends {
            b.clear_next();
        }
        // Optimistic: show the new track immediately.
        self.status = Status {
            state: PlaybackState::Loading,
            position: start_at,
            duration: Duration::from_millis(track.duration_ms),
            output_device: self.status.output_device.clone(),
            signal_path: self.status.signal_path.clone(),
            ..Default::default()
        };
        if kind == LoadKind::Fresh {
            self.playback.stream_refreshed = false;
            self.current_takeover = None;
            self.playback.bypass_local_takeover = None;
            self.lyrics = Load::Loading;
            self.chapters.clear();
            if self.now_tab == NowTab::Chapters {
                self.now_tab = NowTab::Lyrics;
            }
            self.stream_quality = None;
            self.track_qualities = None;
            self.record_recent(&track);
            self.comment_view = CommentView::Hot;
            self.load_track_social(token, &track, cx);
            self.save_playback_queue();
        } else {
            self.save_playback();
        }
        cx.notify();

        let quality = self.settings.quality;
        let cache_key = (track.key.provider != ProviderId::LOCAL)
            .then(|| mono_audio::cache_key(track.key.provider, track.id(), quality));

        if let Some(source) = (track.key.provider == ProviderId::LOCAL)
            .then(|| self.local.opened_source(track.id()))
            .flatten()
            .or_else(|| crate::file_source(&track))
        {
            self.current_takeover = None;
            self.load_into_engine(&track, source, start_at, autoplay, kind, None, cx);
            if self.headless {
                self.lyrics = Load::Idle;
            } else if kind == LoadKind::Fresh {
                self.load_track_aux(token, &track, cx);
            }
            return;
        }

        let use_substitute =
            kind != LoadKind::Fresh && self.playback.current_substitute_track.is_some();
        // Fast path 0: transparent local lossless auto-takeover for online tracks.
        if !use_substitute
            && kind != LoadKind::QualitySwitch
            && self.playback.bypass_local_takeover.as_ref() != Some(&track.key)
            && let Some((local_source, takeover)) = self.try_local_takeover(&track)
        {
            log::info!(
                "local lossless takeover for '{}' -> {}",
                track.name,
                takeover.file_path.display()
            );
            self.current_takeover = Some(takeover);
            self.load_into_engine(&track, local_source, start_at, autoplay, kind, None, cx);
            if kind == LoadKind::Fresh {
                self.load_track_aux(token, &track, cx);
            }
            return;
        }
        self.current_takeover = None;

        // Fast path 1: completed audio file already on disk (instant replay).
        if !use_substitute
            && kind != LoadKind::Refresh
            && let Some(key) = &cache_key
            && let Some(hit) = self.audio_cache.lookup(key)
        {
            log::debug!("playing from disk cache: {}", track.name);
            let info = StreamSource {
                url: hit.path.to_string_lossy().into_owned(),
                headers: Vec::new(),
                expires_at: None,
                bitrate: hit.meta.bitrate,
                size: hit.meta.size,
                format: hit.meta.format,
                trial: false,
                quality: hit.meta.quality,
                range_start_ms: None,
                range_end_ms: None,
                duration_ms: hit.meta.duration_ms,
                gain_mb: hit.meta.gain_mb,
                decrypt: hit.meta.decrypt,
                body_offset: hit.meta.body_offset,
                ..Default::default()
            };
            self.load_into_engine(&track, info, start_at, autoplay, kind, None, cx);
            if kind == LoadKind::Fresh {
                self.load_track_aux(token, &track, cx);
            }
            return;
        }

        // Fast path 2: next-track prefetch already resolved URL & buffered opening bytes.
        let matching_prefetch = (!use_substitute && kind != LoadKind::Refresh)
            .then(|| {
                if self.playback.prefetched.as_ref().is_some_and(|p| {
                    p.key == (track.key.clone(), quality) && !p.source.expires_within(30_000)
                }) {
                    self.playback.prefetched.take()
                } else {
                    None
                }
            })
            .flatten();
        if let Some(pre) = matching_prefetch {
            log::debug!("promoting prefetched track: {}", track.name);
            let ck = (!pre.source.trial).then_some(pre.cache_key);
            self.load_into_engine(&track, pre.source, start_at, autoplay, kind, ck, cx);
            if kind == LoadKind::Fresh {
                self.load_track_aux(token, &track, cx);
            }
            return;
        }

        // Any other prefetch is now stale.
        self.clear_prefetch();

        let stream_track = if use_substitute {
            self.playback
                .current_substitute_track
                .as_ref()
                .unwrap_or(&track)
        } else {
            &track
        };
        let Some(p) = self.provider(stream_track.key.provider) else {
            self.status.state = PlaybackState::Error(t!("state.source_unavailable").into_owned());
            cx.emit(AppEvent::Error(
                t!(
                    "state.play_unsupported",
                    provider = stream_track.key.provider.name()
                )
                .into_owned(),
            ));
            return;
        };
        let id = stream_track.id().to_string();
        let cache_key = if use_substitute { None } else { cache_key };
        let track_meta = track.clone();
        let p2 = p.clone();
        self.io(
            cx,
            async move { p2.stream(&id, quality).await },
            move |this, res, cx| {
                let track = track_meta;
                if this.playback.play_token != token {
                    return;
                }
                let info = match res {
                    // A preview clip or no copyright here: look for the same
                    // recording on another platform before settling.
                    Ok(PlaybackRoute::Stream(info)) if info.trial && kind == LoadKind::Fresh => {
                        this.play_substitute(token, track, Ok(info), start_at, autoplay, cx);
                        return;
                    }
                    Ok(PlaybackRoute::Stream(info)) => info,
                    Ok(PlaybackRoute::Delegated(d)) => {
                        this.load_delegated(&track, d, start_at, autoplay, cx);
                        return;
                    }
                    Err(e) if kind == LoadKind::Fresh && !mono_core::is_session_expired(&e) => {
                        this.play_substitute(
                            token,
                            track,
                            Err(e.to_string()),
                            start_at,
                            autoplay,
                            cx,
                        );
                        return;
                    }
                    Err(e) => {
                        this.on_stream_failed(&track, e.to_string(), kind, cx);
                        return;
                    }
                };
                let ck = if info.trial { None } else { cache_key };
                this.load_into_engine(&track, info, start_at, autoplay, kind, ck, cx);
            },
        );

        if kind == LoadKind::Fresh {
            self.load_track_aux(token, &track, cx);
        }
    }

    fn on_stream_failed(&mut self, track: &Track, error: String, kind: LoadKind, cx: &mut Events) {
        self.playback.listening.finish(&self.db, "error");
        self.status.state = PlaybackState::Error(error.clone());
        cx.emit(AppEvent::Error(
            t!("state.track_play_failed", name = track.name, error = error).into_owned(),
        ));
        self.playback.failures += 1;
        if kind == LoadKind::Fresh && self.playback.failures < 3 && self.queue.len() > 1 {
            self.next(cx);
        }
    }

    /// The track can't be played in full on its own platform (no copyright,
    /// or only a VIP preview): play the same recording from another signed-in
    /// platform instead. `fallback` is the preview stream, or the error, to
    /// use when no platform has it.
    fn play_substitute(
        &mut self,
        token: u64,
        track: Track,
        fallback: Result<StreamSource, String>,
        start_at: Duration,
        autoplay: bool,
        cx: &mut Events,
    ) {
        let candidates: Vec<(ProviderId, Arc<dyn MusicProvider>)> = crate::online::platforms()
            .into_iter()
            .filter(|pid| pid.platform().is_some_and(|p| p.substitutes))
            .filter(|pid| *pid != track.key.provider)
            .filter_map(|pid| {
                let a = self.accounts.get(&pid)?;
                (a.user.is_some() && !a.expired).then(|| (pid, a.provider.clone()))
            })
            .collect();
        let lx_sources = self.lx_sources.clone();
        let lx_enabled = lx_sources.has_enabled()
            && mono_lx_source::mono_provider_to_lx_source(track.key.provider).is_some();
        if candidates.is_empty() && !lx_enabled {
            self.settle_without_substitute(track, fallback, start_at, autoplay, cx);
            return;
        }
        let quality = self.settings.quality;
        let target = track.clone();
        self.io(
            cx,
            async move {
                if lx_enabled
                    && let Some((source_name, stream)) =
                        lx_sources.resolve_track(&target, quality).await
                {
                    return anyhow::Ok(SubstituteOutcome::LxSource {
                        source_name,
                        stream,
                    });
                }
                if let Some((alt, route)) = find_substitute(&target, candidates, quality).await {
                    return anyhow::Ok(SubstituteOutcome::Platform { alt, route });
                }
                anyhow::Ok(SubstituteOutcome::None)
            },
            move |this, found, cx| {
                if this.playback.play_token != token {
                    return;
                }
                match found.ok().unwrap_or(SubstituteOutcome::None) {
                    SubstituteOutcome::LxSource {
                        source_name,
                        stream,
                    } => {
                        log::info!(
                            "playing {} via LX Music source ({})",
                            track.name,
                            source_name
                        );
                        this.current_substitute = None;
                        this.playback.current_substitute_track = None;
                        this.load_into_engine(
                            &track,
                            stream,
                            start_at,
                            autoplay,
                            LoadKind::Fresh,
                            None,
                            cx,
                        );
                    }
                    SubstituteOutcome::Platform { alt, route } => {
                        log::info!(
                            "playing {} from {} instead of {}",
                            track.name,
                            alt.key.provider.name(),
                            track.key.provider.name()
                        );
                        this.current_substitute = Some((alt.key.provider, fallback.is_ok()));
                        this.playback.current_substitute_track = Some(alt);
                        match route {
                            // No disk cache: the cache key names the original platform.
                            PlaybackRoute::Stream(info) => this.load_into_engine(
                                &track,
                                info,
                                start_at,
                                autoplay,
                                LoadKind::Fresh,
                                None,
                                cx,
                            ),
                            PlaybackRoute::Delegated(d) => {
                                this.load_delegated(&track, d, start_at, autoplay, cx)
                            }
                        }
                    }
                    SubstituteOutcome::None => {
                        this.settle_without_substitute(track, fallback, start_at, autoplay, cx);
                    }
                }
            },
        );
    }

    fn settle_without_substitute(
        &mut self,
        track: Track,
        fallback: Result<StreamSource, String>,
        start_at: Duration,
        autoplay: bool,
        cx: &mut Events,
    ) {
        match fallback {
            Ok(preview) => self.load_into_engine(
                &track,
                preview,
                start_at,
                autoplay,
                LoadKind::Fresh,
                None,
                cx,
            ),
            Err(e) => self.on_stream_failed(&track, e, LoadKind::Fresh, cx),
        }
    }

    pub(super) fn maybe_prefetch_next(&mut self, cx: &mut Events) {
        if self.status.state != PlaybackState::Playing
            || self.playback.active_backend != BackendKind::Engine
            || self.sleep == SleepTimer::AfterTrack
        {
            return;
        }
        let dur = self.status.duration;
        if dur < Duration::from_secs(6) {
            return;
        }
        let rem = dur.saturating_sub(self.status.position);
        let window = PREFETCH_REMAINING.max(Duration::from_millis(
            u64::from(self.settings.crossfade_ms).saturating_add(6_000),
        ));
        let past_three_quarters = self.status.position >= dur.mul_f32(0.75);
        if rem > window && !past_three_quarters {
            return;
        }
        let Some(next) = self.queue.peek_next(true).cloned() else {
            return;
        };
        if self
            .playback
            .queued_next
            .as_ref()
            .is_some_and(|q| q.track.key == next.key)
        {
            return;
        }
        let quality = self.settings.quality;
        let key = (next.key.clone(), quality);
        if let Some((held, retry_at)) = &self.playback.prefetch_hold
            && *held == key
            && retry_at.is_none_or(|t| t > Instant::now())
        {
            return;
        }

        // Fast path A: online track eligible for local lossless auto-takeover.
        if let Some((local_source, takeover)) = self.try_local_takeover(&next) {
            self.queue_next_into_engine(next, local_source, Some(takeover), None);
            return;
        }

        // Fast path B: local track (resolve and hand straight to engine for true gapless/crossfade).
        if next.key.provider == ProviderId::LOCAL {
            if self.playback.prefetching.as_ref() == Some(&key) {
                return;
            }
            let Some(p) = self.provider(ProviderId::LOCAL) else {
                return;
            };
            self.playback.prefetching = Some(key.clone());
            let id = next.id().to_string();
            let next_track = next.clone();
            self.io(
                cx,
                async move { p.stream(&id, quality).await },
                move |this, res, _| {
                    if this.playback.prefetching.as_ref() != Some(&key) {
                        return;
                    }
                    this.playback.prefetching = None;
                    if let Ok(PlaybackRoute::Stream(info)) = res {
                        this.queue_next_into_engine(next_track, info, None, None);
                    } else {
                        this.playback.prefetch_hold =
                            Some((key, Some(Instant::now() + PREFETCH_RETRY)));
                    }
                },
            );
            return;
        }

        // Fast path C: online track already cached on disk.
        let ck = mono_audio::cache_key(next.key.provider, next.id(), quality);
        if let Some(hit) = self.audio_cache.lookup(&ck) {
            let info = StreamSource {
                url: hit.path.to_string_lossy().into_owned(),
                headers: Vec::new(),
                expires_at: None,
                bitrate: hit.meta.bitrate,
                size: hit.meta.size,
                format: hit.meta.format,
                trial: false,
                quality: hit.meta.quality,
                range_start_ms: None,
                range_end_ms: None,
                duration_ms: hit.meta.duration_ms,
                gain_mb: hit.meta.gain_mb,
                decrypt: hit.meta.decrypt,
                body_offset: hit.meta.body_offset,
                ..Default::default()
            };
            self.queue_next_into_engine(next, info, None, None);
            return;
        }

        // Fast path D: already resolved & prefetched URL -> queue it into engine now.
        if let Some(pre) = self
            .playback
            .prefetched
            .as_ref()
            .filter(|p| p.key == key && !p.source.expires_within(60_000))
        {
            let source = pre.source.clone();
            let ck = (!source.trial).then(|| pre.cache_key.clone());
            self.queue_next_into_engine(next, source, None, ck);
            return;
        }

        if self.playback.prefetching.as_ref() == Some(&key) {
            return;
        }
        let Some(p) = self.provider(next.key.provider) else {
            return;
        };

        self.playback.prefetching = Some(key.clone());
        let id = next.id().to_string();
        let next_dur = next.duration_ms;
        let next_track = next.clone();
        self.io(
            cx,
            async move { p.stream(&id, quality).await },
            move |this, res, _| {
                if this.playback.prefetching.as_ref() != Some(&key) {
                    return;
                }
                this.playback.prefetching = None;
                let info = match res {
                    Ok(PlaybackRoute::Stream(info)) if !info.trial => info,
                    // Previews and official players can't be pre-loaded: the
                    // track is resolved (or substituted) when its turn comes.
                    Ok(_) => {
                        this.playback.prefetch_hold = Some((key, None));
                        return;
                    }
                    Err(e) => {
                        log::debug!("prefetch of {} failed: {e}", next.name);
                        this.playback.prefetch_hold =
                            Some((key, Some(Instant::now() + PREFETCH_RETRY)));
                        return;
                    }
                };
                let dur_ms = if next_dur > 0 {
                    next_dur
                } else {
                    info.duration_ms.unwrap_or(0)
                };
                let cache_meta = Some(CachedAudioMeta {
                    format: info.format.clone(),
                    quality: info.quality,
                    bitrate: info.bitrate,
                    size: info.size,
                    duration_ms: (dur_ms > 0).then_some(dur_ms),
                    gain_mb: info.gain_mb,
                    decrypt: info.decrypt,
                    body_offset: info.body_offset,
                });
                if let Some(backend) = this.backend_for(BackendKind::Engine) {
                    backend.prefetch(PrefetchRequest {
                        cache_key: ck.clone(),
                        url: info.url.clone(),
                        size: (info.size > 0).then_some(info.size),
                        headers: info.headers.clone(),
                        cache_meta,
                        limit_bytes: DEFAULT_PREFETCH_BYTES,
                    });
                }
                let ck_opt = Some(ck.clone());
                this.playback.prefetched = Some(PrefetchedStream {
                    key,
                    cache_key: ck,
                    source: info.clone(),
                });
                this.queue_next_into_engine(next_track, info, None, ck_opt);
                log::debug!("prefetched & pre-queued next track stream: {}", next.name);
            },
        );
    }

    pub(super) fn control(
        &mut self,
        cmd: crate::Command,
        cx: &mut Events,
    ) -> anyhow::Result<serde_json::Value> {
        use crate::Command as C;
        let cmd = cmd.prepare(&self.queue, &self.status)?;
        match cmd {
            C::Jump(i) => self.play_queue_index(i, cx),
            C::Clear => self.clear_queue(cx),
            C::Mode(mode) => self.set_mode(mode, cx),
            C::History | C::Library(_) => anyhow::bail!("expected library handler"),
            C::Status | C::Queue => {
                return Ok(crate::snapshot(
                    if self.headless { "headless" } else { "desktop" },
                    &self.queue,
                    &self.status,
                    self.settings.volume,
                    matches!(cmd, C::Queue),
                ));
            }
            C::Play(paths) => self.play_list(&crate::files(paths), 0, cx),
            C::Open(paths) => self.open_from_shell(paths, cx),
            C::Online(key) => {
                let track = self.catalog.resolve(key);
                self.play_list(&[track], 0, cx);
            }
            C::Search(..) => anyhow::bail!("unresolved request"),
            C::Volume(v) => self.set_volume(v as f32 / 100., cx),
            C::Takeover | C::Shutdown => anyhow::bail!("already running in desktop mode"),
            _ if self.queue.is_empty() => anyhow::bail!("queue is empty"),
            C::Next => self.next(cx),
            C::Previous => self.previous(cx),
            C::Pause => self.pause(cx),
            C::Resume => self.play(cx),
            C::Seek(ms) => self.seek(Duration::from_millis(ms), cx),
        }
        Ok(serde_json::json!({"accepted": true}))
    }

    pub(super) fn tick(&mut self, cx: &mut Events) {
        self.check_sleep_timer(cx);
        if self.expire_paused_position() {
            cx.notify();
        }
        let Some(generation) = self.playback.loaded_generation else {
            let st = self.backend().status();
            let dev_changed = st.output_device != self.status.output_device;
            let sp_changed = st.signal_path != self.status.signal_path;
            if dev_changed || sp_changed {
                let new_dev = st.output_device.clone();
                self.status.output_device = st.output_device;
                self.status.signal_path = st.signal_path;
                if dev_changed {
                    self.on_active_output_device_changed(new_dev, cx);
                }
                cx.notify();
            }
            return;
        };
        // Events first: they decide seamless transitions, auto-advance, and URL refresh.
        let mut ended = false;
        let mut transitioned_to: Option<u64> = None;
        for event in self.backend().drain_events() {
            match event {
                PlaybackEvent::Transitioned { from, to } if from == generation => {
                    transitioned_to = Some(to);
                }
                PlaybackEvent::Ended(g) if g == generation => ended = true,
                PlaybackEvent::Failed {
                    generation: g,
                    error,
                    expired,
                } if g == generation => {
                    let stale = expired
                        || self
                            .playback
                            .current_stream
                            .as_ref()
                            .is_some_and(|st| st.expires_within(0));
                    if stale && !self.playback.stream_refreshed {
                        // Signed URL expired: get a new one, keep the position.
                        log::info!("stream URL expired, refreshing: {error}");
                        self.playback.stream_refreshed = true;
                        let at = self.status.position;
                        let autoplay = self.status.state != PlaybackState::Paused;
                        self.load_current(at, autoplay, LoadKind::Refresh, cx);
                        return;
                    }
                    self.playback.listening.finish(&self.db, "error");
                    self.status.state = PlaybackState::Error(error.clone());
                    self.playback.loaded_generation = None;
                    cx.emit(AppEvent::Error(error));
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        if let Some(next_gen) = transitioned_to
            && self
                .playback
                .queued_next
                .as_ref()
                .is_some_and(|q| q.generation == next_gen)
        {
            let queued = self.playback.queued_next.take().unwrap();
            self.playback.listening.finish(&self.db, "ended");
            self.clear_current_position();
            self.queue.advance(true);
            self.playback.position_updated_at_ms = 0;
            self.playback.expired_position_ms = self
                .saved_track_position()
                .filter(|saved| !resume_is_fresh(saved.updated_at_ms, now_ms()))
                .map(|saved| saved.position_ms);
            self.current_substitute = None;
            self.playback.current_substitute_track = None;
            self.playback.play_token += 1;
            let token = self.playback.play_token;
            self.playback.loaded_generation = Some(next_gen);
            self.playback.stream_refreshed = false;
            self.stream_quality = queued.source.quality;
            self.playback.current_stream = Some(queued.source);
            self.current_takeover = queued.takeover;
            self.playback.bypass_local_takeover = None;
            self.playback.prefetched = None;
            self.playback.prefetching = None;
            self.lyrics = Load::Loading;
            self.chapters.clear();
            if self.now_tab == NowTab::Chapters {
                self.now_tab = NowTab::Lyrics;
            }
            self.track_qualities = None;
            self.comment_view = CommentView::Hot;
            self.record_recent(&queued.track);
            self.load_track_social(token, &queued.track, cx);
            self.load_track_aux(token, &queued.track, cx);
            let s = self.backend().status();
            let prev_dev = self.status.output_device.clone();
            self.status = s;
            self.playback
                .listening
                .observe(&self.db, &queued.track, &self.status);
            if self.status.duration.is_zero() && queued.track.duration_ms > 0 {
                self.status.duration = Duration::from_millis(queued.track.duration_ms);
            }
            self.save_playback_queue();
            if self.status.output_device != prev_dev {
                self.on_active_output_device_changed(self.status.output_device.clone(), cx);
            }
            cx.notify();
            return;
        }
        if ended {
            self.playback.listening.finish(&self.db, "ended");
        }
        if ended && self.sleep == SleepTimer::AfterTrack {
            // Sleep timer "after this track": stop instead of advancing.
            self.clear_current_position();
            self.sleep = SleepTimer::Off;
            self.status.state = PlaybackState::Ended;
            self.save_playback();
            cx.emit(AppEvent::Notify(t!("sleep.done").into_owned()));
            cx.notify();
            return;
        }
        if ended {
            self.clear_current_position();
            if self.queue.advance(true).is_some() {
                self.start_current(cx);
            } else {
                self.status.state = PlaybackState::Ended;
                self.save_playback();
            }
            cx.notify();
            return;
        }

        let s = self.backend().status();
        if s.generation != generation {
            return;
        }
        if let Some(track) = self.queue.current() {
            self.playback.listening.observe(&self.db, track, &s);
        }
        let dev_changed = s.output_device != self.status.output_device;
        let changed = s.state != self.status.state
            || dev_changed
            || s.signal_path != self.status.signal_path
            || s.position.as_millis() / 100 != self.status.position.as_millis() / 100
            || (s.buffered - self.status.buffered).abs() > 0.01;
        if !changed {
            return;
        }
        // Keep the metadata duration if the decoder doesn't know it.
        let duration = self.status.duration;
        self.status = s;
        if self.status.duration.is_zero() {
            self.status.duration = duration;
        }
        if dev_changed {
            self.on_active_output_device_changed(self.status.output_device.clone(), cx);
        }
        if self.status.state == PlaybackState::Playing {
            self.maybe_extend_queue(cx);
            self.maybe_prefetch_next(cx);
            if self.playback.last_playback_save.elapsed() >= PLAYBACK_SAVE_INTERVAL {
                self.save_playback();
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{RESUME_WINDOW_MS, resume_is_fresh};

    #[test]
    fn resume_window_expires_at_the_boundary() {
        let now = 2 * RESUME_WINDOW_MS;
        assert!(resume_is_fresh(now - RESUME_WINDOW_MS + 1, now));
        assert!(!resume_is_fresh(now - RESUME_WINDOW_MS, now));
        assert!(!resume_is_fresh(0, now));
        assert!(!resume_is_fresh(now + 1, now));
    }
}
