//! In-memory cache eviction for pages, searches, charts and artist albums.
//! SQLite keeps the full offline cache; these methods only bound RAM usage.

use std::time::Instant;

use super::Events;
use mono_core::ProviderId;

use super::{AppState, Route};

const MAX_CACHED_PAGES: usize = 12;
const MAX_CACHED_SEARCHES: usize = 12;
const MAX_CACHED_CHARTS: usize = 6;
const MAX_CACHED_ARTIST_ALBUMS: usize = 12;

impl AppState {
    pub(super) fn prune_pages(&mut self) {
        if self.pages.entries.len() <= MAX_CACHED_PAGES {
            return;
        }
        let keep_daily = self.shown_dailies();
        let mut candidates: Vec<(Route, Instant)> = self
            .pages
            .entries
            .keys()
            .filter(|r| **r != self.route && !keep_daily.contains(r))
            .map(|r| {
                let ts = self
                    .pages
                    .accessed_at
                    .get(r)
                    .or_else(|| self.pages.loaded_at.get(r))
                    .copied()
                    .unwrap_or_else(Instant::now);
                (r.clone(), ts)
            })
            .collect();
        candidates.sort_by_key(|(_, t)| *t);
        let drop_n = self.pages.entries.len().saturating_sub(MAX_CACHED_PAGES);
        for (route, _) in candidates.into_iter().take(drop_n) {
            self.pages.entries.remove(&route);
            self.pages.loaded_at.remove(&route);
            self.pages.accessed_at.remove(&route);
        }
    }

    pub(super) fn prune_searches(&mut self) {
        if self.search.results.len() <= MAX_CACHED_SEARCHES {
            return;
        }
        let active_kw = match &self.route {
            Route::Search(kw) => Some(kw.clone()),
            _ => None,
        };
        let to_remove: Vec<_> = self
            .search
            .results
            .keys()
            .filter(|(_, kw, _)| active_kw.as_deref() != Some(kw.as_str()))
            .take(
                self.search
                    .results
                    .len()
                    .saturating_sub(MAX_CACHED_SEARCHES),
            )
            .cloned()
            .collect();
        for key in to_remove {
            self.search.results.remove(&key);
            self.search.exhausted.remove(&key);
        }
    }

    pub(super) fn prune_charts(&mut self) {
        if self.charts.details.len() <= MAX_CACHED_CHARTS {
            return;
        }
        let pid = self.chart_provider;
        let sel = self.selected_chart_id(pid);
        let mut candidates: Vec<((ProviderId, String), Instant)> = self
            .charts
            .details
            .keys()
            .filter(|(p, id)| !(*p == pid && sel.as_deref() == Some(id.as_str())))
            .map(|k| {
                let ts = self
                    .charts
                    .loaded_at
                    .get(k)
                    .copied()
                    .unwrap_or_else(Instant::now);
                (k.clone(), ts)
            })
            .collect();
        candidates.sort_by_key(|(_, t)| *t);
        let drop_n = self.charts.details.len().saturating_sub(MAX_CACHED_CHARTS);
        for (key, _) in candidates.into_iter().take(drop_n) {
            self.charts.details.remove(&key);
            self.charts.loaded_at.remove(&key);
        }
    }

    pub(super) fn prune_artist_albums(&mut self) {
        if self.pages.artist_albums.len() <= MAX_CACHED_ARTIST_ALBUMS {
            return;
        }
        let active = match &self.route {
            Route::Artist(pid, id) => Some((*pid, id.clone())),
            _ => None,
        };
        let to_remove: Vec<_> = self
            .pages
            .artist_albums
            .keys()
            .filter(|k| active.as_ref() != Some(*k))
            .take(
                self.pages
                    .artist_albums
                    .len()
                    .saturating_sub(MAX_CACHED_ARTIST_ALBUMS),
            )
            .cloned()
            .collect();
        for key in to_remove {
            self.pages.artist_albums.remove(&key);
        }
    }

    /// Drop cached pages for local files after a rescan/playlist edit and
    /// reload the one the user is looking at.
    pub(super) fn invalidate_local_pages(&mut self, cx: &mut Events) {
        self.pages.entries.retain(|r, _| {
            !matches!(
                r,
                Route::Playlist(ProviderId::LOCAL, _)
                    | Route::Album(ProviderId::LOCAL, _)
                    | Route::Artist(ProviderId::LOCAL, _)
            )
        });
        self.search
            .results
            .retain(|(pid, _, _), _| *pid != ProviderId::LOCAL);
        self.pages
            .artist_albums
            .retain(|(pid, _), _| *pid != ProviderId::LOCAL);
        let cur = self.route.clone();
        if matches!(
            cur,
            Route::Playlist(ProviderId::LOCAL, _)
                | Route::Album(ProviderId::LOCAL, _)
                | Route::Artist(ProviderId::LOCAL, _)
        ) {
            self.ensure_loaded(&cur, true, cx);
        }
    }
}
