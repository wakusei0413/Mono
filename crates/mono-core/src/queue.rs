use std::borrow::Cow;

use rand::seq::SliceRandom;
use rust_i18n::t;
use serde::{Deserialize, Serialize};

use crate::{ProviderId, Track};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PlayMode {
    /// Play through the list, then loop back to the start.
    #[default]
    RepeatAll,
    RepeatOne,
    Shuffle,
}

impl PlayMode {
    pub fn next(self) -> Self {
        match self {
            PlayMode::RepeatAll => PlayMode::RepeatOne,
            PlayMode::RepeatOne => PlayMode::Shuffle,
            PlayMode::Shuffle => PlayMode::RepeatAll,
        }
    }

    pub fn label(self) -> Cow<'static, str> {
        match self {
            PlayMode::RepeatAll => t!("play_mode.repeat_all"),
            PlayMode::RepeatOne => t!("play_mode.repeat_one"),
            PlayMode::Shuffle => t!("play_mode.shuffle"),
        }
    }
}

/// Play queue state machine. `order` is the playback order over `tracks`
/// (identity, or a shuffled permutation).
///
/// A queue only ever holds one platform's tracks: platforms may need
/// different playback engines, and switching engines mid-queue is not
/// something we want to do silently.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayQueue {
    tracks: Vec<Track>,
    order: Vec<usize>,
    /// Position inside `order`.
    cursor: Option<usize>,
    mode: PlayMode,
}

impl PlayQueue {
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn order(&self) -> &[usize] {
        &self.order
    }

    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    pub fn mode(&self) -> PlayMode {
        self.mode
    }

    /// Reconstruct a queue from persisted parts and repair any broken invariants.
    pub fn from_parts(
        tracks: Vec<Track>,
        order: Vec<usize>,
        cursor: Option<usize>,
        mode: PlayMode,
    ) -> Self {
        let mut q = Self {
            tracks,
            order,
            cursor,
            mode,
        };
        q.sanitize();
        q
    }

    pub fn current(&self) -> Option<&Track> {
        self.cursor.map(|c| &self.tracks[self.order[c]])
    }

    pub fn current_index(&self) -> Option<usize> {
        self.cursor.map(|c| self.order[c])
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// The platform every track in the queue comes from.
    pub fn provider(&self) -> Option<ProviderId> {
        self.tracks.first().map(|t| t.key.provider)
    }

    /// Replace the queue and start at `start` (index into `tracks`). Tracks
    /// from other platforms than the starting one are dropped (a mixed list,
    /// e.g. play history, queues only the clicked track's platform).
    pub fn replace(&mut self, tracks: Vec<Track>, start: usize) {
        let Some(provider) = tracks.get(start).or(tracks.first()).map(|t| t.key.provider) else {
            self.clear();
            return;
        };
        let start = start.min(tracks.len() - 1);
        let start = tracks[..start]
            .iter()
            .filter(|t| t.key.provider == provider)
            .count();
        self.tracks = tracks
            .into_iter()
            .filter(|t| t.key.provider == provider)
            .collect();
        self.rebuild_order(Some(start));
    }

    /// Whether `track` can join the queue without replacing it.
    pub fn accepts(&self, track: &Track) -> bool {
        self.provider().is_none_or(|p| p == track.key.provider)
    }

    /// Insert after the current track (or append when idle), make it current
    /// and return its index. `None` (queue untouched) when the track is from
    /// another platform: the caller decides whether to replace the queue.
    pub fn play_next(&mut self, track: Track) -> Option<usize> {
        if !self.accepts(&track) {
            return None;
        }
        if let Some(existing) = self.tracks.iter().position(|t| t.key == track.key) {
            self.jump_to(existing);
            return Some(existing);
        }
        let at = self.current_index().map_or(self.tracks.len(), |i| i + 1);
        self.tracks.insert(at, track);
        self.rebuild_order(Some(at));
        Some(at)
    }

    /// Insert `track` right after the current track without interrupting
    /// playback. Returns `false` if `track` belongs to another platform.
    pub fn enqueue_next(&mut self, track: Track) -> bool {
        if !self.accepts(&track) {
            return false;
        }
        let Some(cur_pos) = self.cursor else {
            self.replace(vec![track], 0);
            return true;
        };
        let cur_idx = self.order[cur_pos];
        if self.tracks[cur_idx].key == track.key {
            return true;
        }
        // If already in the queue, move its order slot right after `cur_pos`.
        if let Some(existing_idx) = self.tracks.iter().position(|t| t.key == track.key) {
            if let Some(old_pos) = self.order.iter().position(|&i| i == existing_idx) {
                self.order.remove(old_pos);
                let new_cur = if old_pos < cur_pos {
                    cur_pos - 1
                } else {
                    cur_pos
                };
                self.cursor = Some(new_cur);
                self.order
                    .insert((new_cur + 1).min(self.order.len()), existing_idx);
            }
            return true;
        }
        let new_idx = self.tracks.len();
        self.tracks.push(track);
        self.order
            .insert((cur_pos + 1).min(self.order.len()), new_idx);
        true
    }

    pub fn set_mode(&mut self, mode: PlayMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        let current = self.current_index();
        self.rebuild_order(current);
    }

    /// Move to the track at `index` (into `tracks`).
    pub fn jump_to(&mut self, index: usize) -> Option<&Track> {
        let c = self.order.iter().position(|&i| i == index)?;
        self.cursor = Some(c);
        self.current()
    }

    /// Advance. `auto` is true when the previous track finished by itself,
    /// which is the only case where `RepeatOne` stays on the same track.
    pub fn advance(&mut self, auto: bool) -> Option<&Track> {
        if self.order.is_empty() {
            return None;
        }
        let c = self.cursor.unwrap_or(0);
        let next = if auto && self.mode == PlayMode::RepeatOne {
            c
        } else {
            (c + 1) % self.order.len()
        };
        self.cursor = Some(next);
        self.current()
    }

    /// Look ahead at the track `advance(auto)` would move to, without mutating
    /// the queue (used for preloading the upcoming track).
    pub fn peek_next(&self, auto: bool) -> Option<&Track> {
        if self.order.is_empty() {
            return None;
        }
        let c = self.cursor.unwrap_or(0);
        let next = if auto && self.mode == PlayMode::RepeatOne {
            c
        } else {
            (c + 1) % self.order.len()
        };
        self.tracks.get(*self.order.get(next)?)
    }

    /// Validate and repair invariants after deserialising from disk.
    pub fn sanitize(&mut self) {
        let n = self.tracks.len();
        if n == 0 {
            self.clear();
            return;
        }
        let valid_order = self.order.len() == n && {
            let mut seen = vec![false; n];
            self.order.iter().all(|&i| {
                if i < n && !seen[i] {
                    seen[i] = true;
                    true
                } else {
                    false
                }
            })
        };
        if !valid_order {
            let cur = self
                .cursor
                .and_then(|c| self.order.get(c).copied())
                .filter(|&i| i < n)
                .or(Some(0));
            self.rebuild_order(cur);
        } else if self.cursor.is_some_and(|c| c >= n) {
            self.cursor = Some(0);
        }
    }

    pub fn back(&mut self) -> Option<&Track> {
        if self.order.is_empty() {
            return None;
        }
        let c = self.cursor.unwrap_or(0);
        self.cursor = Some((c + self.order.len() - 1) % self.order.len());
        self.current()
    }

    pub fn remove(&mut self, index: usize) {
        if index >= self.tracks.len() {
            return;
        }
        let current = self.current_index();
        self.tracks.remove(index);
        let keep = match current {
            Some(c) if c == index => (index < self.tracks.len()).then_some(index),
            Some(c) if c > index => Some(c - 1),
            other => other,
        };
        self.rebuild_order(keep);
    }

    /// Move the track at `from` to position `to` (indices into `tracks`,
    /// i.e. the list as shown). Playback order and the current track are
    /// kept: in shuffle mode the shuffled order is remapped, not reshuffled.
    pub fn move_track(&mut self, from: usize, to: usize) {
        let n = self.tracks.len();
        if from >= n || to >= n || from == to {
            return;
        }
        let track = self.tracks.remove(from);
        self.tracks.insert(to, track);
        // Where each old index ended up.
        let remap = |i: usize| -> usize {
            if i == from {
                to
            } else if from < to && i > from && i <= to {
                i - 1
            } else if to < from && i >= to && i < from {
                i + 1
            } else {
                i
            }
        };
        if self.mode == PlayMode::Shuffle {
            for i in &mut self.order {
                *i = remap(*i);
            }
        } else {
            let current = self.current_index().map(remap);
            self.order = (0..n).collect();
            self.cursor = current;
        }
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
        self.order.clear();
        self.cursor = None;
    }

    fn rebuild_order(&mut self, current: Option<usize>) {
        let n = self.tracks.len();
        let current = current.filter(|&c| c < n);
        self.order = (0..n).collect();
        if self.mode == PlayMode::Shuffle {
            self.order.shuffle(&mut rand::rng());
            // Keep the current track first so "next" never replays it.
            if let Some(cur) = current
                && let Some(p) = self.order.iter().position(|&i| i == cur)
            {
                self.order.swap(0, p);
            }
            self.cursor = current.map(|_| 0);
        } else {
            self.cursor = current;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Album, ProviderId, TrackKey};

    fn t(id: &str) -> Track {
        on(ProviderId::NetEase, id)
    }

    fn on(provider: ProviderId, id: &str) -> Track {
        Track {
            key: TrackKey {
                provider,
                id: id.into(),
            },
            name: id.into(),
            alias: None,
            artists: vec![],
            album: Album::default(),
            duration_ms: 0,
            vip: false,
        }
    }

    #[test]
    fn sequential_wraps() {
        let mut q = PlayQueue::default();
        q.replace(vec![t("a"), t("b"), t("c")], 2);
        assert_eq!(q.current().unwrap().id(), "c");
        assert_eq!(q.advance(false).unwrap().id(), "a");
        assert_eq!(q.back().unwrap().id(), "c");
    }

    #[test]
    fn repeat_one_only_on_auto() {
        let mut q = PlayQueue::default();
        q.replace(vec![t("a"), t("b")], 0);
        q.set_mode(PlayMode::RepeatOne);
        assert_eq!(q.advance(true).unwrap().id(), "a");
        assert_eq!(q.advance(false).unwrap().id(), "b");
    }

    #[test]
    fn shuffle_keeps_current_and_visits_all() {
        let mut q = PlayQueue::default();
        q.replace((0..20).map(|i| t(&i.to_string())).collect(), 5);
        q.set_mode(PlayMode::Shuffle);
        assert_eq!(q.current().unwrap().id(), "5");
        let mut seen = std::collections::HashSet::new();
        for _ in 0..20 {
            seen.insert(q.advance(false).unwrap().id().to_string());
        }
        assert_eq!(seen.len(), 20);
    }

    #[test]
    fn play_next_and_remove() {
        let mut q = PlayQueue::default();
        q.replace(vec![t("a"), t("b")], 0);
        q.play_next(t("x"));
        assert_eq!(q.current().unwrap().id(), "x");
        assert_eq!(q.tracks()[1].id(), "x");
        q.remove(1);
        assert_eq!(q.current().unwrap().id(), "b");
    }

    #[test]
    fn one_platform_per_queue() {
        let mut q = PlayQueue::default();
        // Mixed history: clicking the QQ track queues only QQ tracks.
        q.replace(
            vec![
                t("a"),
                on(ProviderId::QqMusic, "q1"),
                t("b"),
                on(ProviderId::QqMusic, "q2"),
            ],
            3,
        );
        assert_eq!(q.provider(), Some(ProviderId::QqMusic));
        assert_eq!(q.len(), 2);
        assert_eq!(q.current().unwrap().id(), "q2");
        // Another platform's track is refused, the queue is untouched.
        assert_eq!(q.play_next(t("x")), None);
        assert_eq!(q.len(), 2);
        assert_eq!(q.play_next(on(ProviderId::QqMusic, "q3")), Some(2));
    }

    #[test]
    fn peek_next_and_sanitize() {
        let mut q = PlayQueue::default();
        q.replace(vec![t("a"), t("b"), t("c")], 1);
        assert_eq!(q.peek_next(true).unwrap().id(), "c");
        q.set_mode(PlayMode::RepeatOne);
        assert_eq!(q.peek_next(true).unwrap().id(), "b");
        assert_eq!(q.peek_next(false).unwrap().id(), "c");
        // Corrupt order/cursor and repair.
        q.order = vec![99];
        q.cursor = Some(5);
        q.sanitize();
        assert_eq!(q.order.len(), 3);
        assert!(q.current().is_some());
    }

    fn names(q: &PlayQueue) -> Vec<String> {
        q.tracks().iter().map(|t| t.name.clone()).collect()
    }

    #[test]
    fn move_track_keeps_current_and_order() {
        let mut q = PlayQueue::default();
        q.replace(vec![t("a"), t("b"), t("c"), t("d")], 1); // current b
        q.move_track(0, 3); // a to the end
        assert_eq!(names(&q), ["b", "c", "d", "a"]);
        assert_eq!(q.current().unwrap().name, "b");
        assert_eq!(q.advance(false).unwrap().name, "c");
        q.move_track(3, 0); // a back to the front; current c
        assert_eq!(names(&q), ["a", "b", "c", "d"]);
        assert_eq!(q.current().unwrap().name, "c");
        assert_eq!(q.peek_next(false).unwrap().name, "d");
    }

    #[test]
    fn move_track_in_shuffle_remaps_order() {
        let mut q = PlayQueue::default();
        q.set_mode(PlayMode::Shuffle);
        q.replace(vec![t("a"), t("b"), t("c"), t("d")], 2);
        let before: Vec<String> = q
            .order()
            .iter()
            .map(|&i| q.tracks()[i].name.clone())
            .collect();
        q.move_track(2, 0);
        let after: Vec<String> = q
            .order()
            .iter()
            .map(|&i| q.tracks()[i].name.clone())
            .collect();
        assert_eq!(before, after);
        assert_eq!(q.current().unwrap().name, "c");
    }
}
