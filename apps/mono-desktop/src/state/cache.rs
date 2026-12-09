//! In-memory cache eviction for pages, searches, charts and artist albums.
//! SQLite keeps the full offline cache; these methods only bound RAM usage.

use std::time::Instant;

use gpui_kit::Context;
use mono_core::ProviderId;

use super::{AppState, Route};

const MAX_CACHED_PAGES: usize = 12;
const MAX_CACHED_SEARCHES: usize = 12;
const MAX_CACHED_CHARTS: usize = 6;
const MAX_CACHED_ARTIST_ALBUMS: usize = 12;

impl AppState {
    pub(super) fn prune_pages(&mut self) {
        if self.pages.len() <= MAX_CACHED_PAGES {
            return;
        }
        let keep_daily = (self.route == Route::Home).then(|| Route::Daily(self.primary()));
        let mut candidates: Vec<(Route, Instant)> = self
            .pages
            .keys()
            .filter(|r| **r != self.route && !keep_daily.as_ref().is_some_and(|d| d == *r))
            .map(|r| {
                let ts = self
                    .page_accessed_at
                    .get(r)
                    .or_else(|| self.page_loaded_at.get(r))
                    .copied()
                    .unwrap_or_else(Instant::now);
                (r.clone(), ts)
            })
            .collect();
        candidates.sort_by_key(|(_, t)| *t);
        let drop_n = self.pages.len().saturating_sub(MAX_CACHED_PAGES);
        for (route, _) in candidates.into_iter().take(drop_n) {
            self.pages.remove(&route);
            self.page_loaded_at.remove(&route);
            self.page_accessed_at.remove(&route);
        }
    }

    pub(super) fn prune_searches(&mut self) {
        if self.searches.len() <= MAX_CACHED_SEARCHES {
            return;
        }
        let active_kw = match &self.route {
            Route::Search(kw) => Some(kw.clone()),
            _ => None,
        };
        let to_remove: Vec<_> = self
            .searches
            .keys()
            .filter(|(_, kw, _)| active_kw.as_deref() != Some(kw.as_str()))
            .take(self.searches.len().saturating_sub(MAX_CACHED_SEARCHES))
            .cloned()
            .collect();
        for key in to_remove {
            self.searches.remove(&key);
            self.search_exhausted.remove(&key);
        }
    }

    pub(super) fn prune_charts(&mut self) {
        if self.chart_details.len() <= MAX_CACHED_CHARTS {
            return;
        }
        let pid = self.chart_provider;
        let sel = self.selected_chart_id(pid);
        let mut candidates: Vec<((ProviderId, String), Instant)> = self
            .chart_details
            .keys()
            .filter(|(p, id)| !(*p == pid && sel.as_deref() == Some(id.as_str())))
            .map(|k| {
                let ts = self
                    .chart_loaded_at
                    .get(k)
                    .copied()
                    .unwrap_or_else(Instant::now);
                (k.clone(), ts)
            })
            .collect();
        candidates.sort_by_key(|(_, t)| *t);
        let drop_n = self.chart_details.len().saturating_sub(MAX_CACHED_CHARTS);
        for (key, _) in candidates.into_iter().take(drop_n) {
            self.chart_details.remove(&key);
            self.chart_loaded_at.remove(&key);
        }
    }

    pub(super) fn prune_artist_albums(&mut self) {
        if self.artist_albums.len() <= MAX_CACHED_ARTIST_ALBUMS {
            return;
        }
        let active = match &self.route {
            Route::Artist(pid, id) => Some((*pid, id.clone())),
            _ => None,
        };
        let to_remove: Vec<_> = self
            .artist_albums
            .keys()
            .filter(|k| active.as_ref() != Some(*k))
            .take(
                self.artist_albums
                    .len()
                    .saturating_sub(MAX_CACHED_ARTIST_ALBUMS),
            )
            .cloned()
            .collect();
        for key in to_remove {
            self.artist_albums.remove(&key);
        }
    }

    /// Drop cached pages for local files after a rescan/playlist edit and
    /// reload the one the user is looking at.
    pub(super) fn invalidate_local_pages(&mut self, cx: &mut Context<Self>) {
        self.pages.retain(|r, _| {
            !matches!(
                r,
                Route::Playlist(ProviderId::Local, _)
                    | Route::Album(ProviderId::Local, _)
                    | Route::Artist(ProviderId::Local, _)
            )
        });
        self.searches
            .retain(|(pid, _, _), _| *pid != ProviderId::Local);
        self.artist_albums
            .retain(|(pid, _), _| *pid != ProviderId::Local);
        let cur = self.route.clone();
        if matches!(
            cur,
            Route::Playlist(ProviderId::Local, _)
                | Route::Album(ProviderId::Local, _)
                | Route::Artist(ProviderId::Local, _)
        ) {
            self.ensure_loaded(&cur, true, cx);
        }
    }
}
