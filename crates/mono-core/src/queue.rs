use rand::seq::SliceRandom;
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

    pub fn label(self) -> &'static str {
        match self {
            PlayMode::RepeatAll => "列表循环",
            PlayMode::RepeatOne => "单曲循环",
            PlayMode::Shuffle => "随机播放",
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

    pub fn mode(&self) -> PlayMode {
        self.mode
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
        let Some(provider) = tracks
            .get(start)
            .or(tracks.first())
            .map(|t| t.key.provider)
        else {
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
}
