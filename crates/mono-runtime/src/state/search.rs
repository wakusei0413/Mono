//! Multi-platform search, suggestions, hot searches, and pagination.

use super::Events;
use mono_core::{ProviderId, SearchKind, SearchPage, SearchResults, is_unsupported};

use super::{AppEvent, AppState, Load, Route};

impl AppState {
    // ----------------------------------------------------------------- search

    pub fn search_result(&self, keyword: &str, kind: SearchKind) -> Load<SearchPage> {
        self.search_result_for(self.search_provider, keyword, kind)
    }

    pub fn search_result_for(
        &self,
        pid: ProviderId,
        keyword: &str,
        kind: SearchKind,
    ) -> Load<SearchPage> {
        self.search
            .results
            .get(&(pid, keyword.to_string(), kind))
            .cloned()
            .unwrap_or(Load::Idle)
    }

    /// Platforms searched by the all-platforms view, one section each: the
    /// primary platform, then signed-in platforms, then the local library.
    /// Platforms the user hasn't signed in to are never queried there.
    pub fn search_platforms(&self) -> Vec<ProviderId> {
        let primary = self.primary();
        let mut list = Vec::new();
        if self.accounts.contains_key(&primary) {
            list.push(primary);
        }
        for (pid, _) in self.signed_in() {
            if pid != primary {
                list.push(pid);
            }
        }
        for (&pid, account) in &self.accounts {
            if pid != ProviderId::LOCAL
                && !list.contains(&pid)
                && !account.provider.capabilities().requires_login
            {
                list.push(pid);
            }
        }
        if primary != ProviderId::LOCAL && self.accounts.contains_key(&ProviderId::LOCAL) {
            list.push(ProviderId::LOCAL);
        }
        list
    }

    /// Whether the search page currently shows the all-platforms view.
    pub fn searching_all(&self) -> bool {
        self.search_all && self.search_platforms().len() > 1
    }

    /// Search-box dropdown entries for `keyword` (hot searches when empty),
    /// always from the primary platform.
    pub fn suggestions(&self, keyword: &str) -> Load<Vec<String>> {
        self.search
            .suggestions
            .get(keyword.trim())
            .cloned()
            .unwrap_or(Load::Idle)
    }

    pub fn request_suggestions(&mut self, keyword: &str, cx: &mut Events) {
        let keyword = keyword.trim().to_string();
        if let Some(Load::Ready(_) | Load::Loading) = self.search.suggestions.get(&keyword) {
            return;
        }
        let Some(p) = self.provider(self.primary()) else {
            return;
        };
        // Typed keywords are many and short-lived; hot searches are kept.
        if self.search.suggestions.len() > 200 {
            self.search.suggestions.retain(|k, _| k.is_empty());
        }
        self.search
            .suggestions
            .insert(keyword.clone(), Load::Loading);
        let kw = keyword.clone();
        let epoch = self.search.epoch;
        self.io(
            cx,
            async move {
                if kw.is_empty() {
                    p.hot_searches().await
                } else {
                    p.search_suggestions(&kw).await
                }
            },
            move |this, res, _| {
                if this.search.epoch != epoch {
                    return;
                }
                let value = match res {
                    Ok(list) => Load::Ready(list),
                    // A platform without the endpoint just shows nothing.
                    Err(e) if is_unsupported(&e) => Load::Ready(Vec::new()),
                    Err(e) => {
                        log::debug!("search suggestions for {keyword:?} failed: {e}");
                        Load::Failed(e.to_string())
                    }
                };
                this.search.suggestions.insert(keyword, value);
            },
        );
    }

    pub fn set_search_kind(&mut self, kind: SearchKind, cx: &mut Events) {
        self.search_kind = kind;
        if let Route::Search(keyword) = self.route.clone() {
            self.load_search(keyword, kind, false, cx);
        }
        cx.notify();
    }

    pub fn set_search_provider(&mut self, pid: ProviderId, cx: &mut Events) {
        if !self.accounts.contains_key(&pid) || (!self.search_all && self.search_provider == pid) {
            return;
        }
        self.search_all = false;
        self.search_provider = pid;
        let kind = self.search_kind;
        if let Route::Search(keyword) = self.route.clone() {
            self.load_search(keyword, kind, false, cx);
        }
        cx.notify();
    }

    /// Search each source and display its results in a separate section.
    pub fn set_search_all(&mut self, cx: &mut Events) {
        if self.search_all {
            return;
        }
        self.search_all = true;
        if let Some(&first) = self.search_platforms().first() {
            self.search_provider = first;
        }
        let kind = self.search_kind;
        if let Route::Search(keyword) = self.route.clone() {
            self.load_search(keyword, kind, false, cx);
        }
        cx.notify();
    }

    pub(super) fn load_search(
        &mut self,
        keyword: String,
        kind: SearchKind,
        force: bool,
        cx: &mut Events,
    ) {
        if self.searching_all() {
            let platforms = self.search_platforms();
            if let Some(&first) = platforms.first() {
                self.search_provider = first;
            }
            for pid in platforms {
                self.load_search_from(pid, keyword.clone(), kind, force, cx);
            }
            return;
        }
        let pid = self.search_provider;
        self.load_search_from(pid, keyword, kind, force, cx);
    }

    /// Run one platform's search unless it already ran (or `force`).
    pub fn load_search_from(
        &mut self,
        pid: ProviderId,
        keyword: String,
        kind: SearchKind,
        force: bool,
        cx: &mut Events,
    ) {
        let key = (pid, keyword.clone(), kind);
        match self.search.results.get(&key) {
            Some(Load::Loading) => return,
            Some(Load::Ready(_)) if !force => return,
            _ => {}
        }
        let Some(p) = self.provider(pid) else {
            return;
        };
        self.search.results.insert(key.clone(), Load::Loading);
        self.search.loading_more.remove(&key);
        self.search.exhausted.remove(&key);
        let limit = page_limit(pid, kind);
        let slots = self.search.slots.clone();
        let epoch = self.search.epoch;
        self.io(
            cx,
            async move {
                let _slot = slots.acquire().await?;
                tokio::time::timeout(
                    std::time::Duration::from_secs(20),
                    p.search(&keyword, kind, 0, limit),
                )
                .await?
            },
            move |this, res, cx| {
                if this.search.epoch != epoch {
                    return;
                }
                let is_autoplay_target = kind == SearchKind::Tracks
                    && pid == this.search_provider
                    && this.playback.autoplay_route == Some(Route::Search(key.1.clone()));
                if is_autoplay_target {
                    this.playback.autoplay_route = None;
                }
                if let (
                    true,
                    Ok(SearchPage {
                        results: SearchResults::Tracks(tracks),
                        ..
                    }),
                ) = (is_autoplay_target, &res)
                {
                    let tracks = tracks.clone();
                    this.play_list(&tracks, 0, cx);
                }
                this.search.results.insert(
                    key,
                    match res {
                        Ok(page) => Load::Ready(page),
                        // A platform without this kind of search has no results.
                        Err(e) if is_unsupported(&e) => Load::Ready(SearchPage {
                            total: 0,
                            results: SearchResults::empty(kind),
                        }),
                        Err(e) => Load::Failed(e.to_string()),
                    },
                );
                this.prune_searches();
            },
        );
    }

    pub fn can_load_more_search(&self, pid: ProviderId, keyword: &str, kind: SearchKind) -> bool {
        let key = (pid, keyword.to_string(), kind);
        if self.search.exhausted.contains(&key) {
            return false;
        }
        matches!(
            self.search.results.get(&key),
            Some(Load::Ready(page)) if !page.is_empty() && (page.len() as u64) < page.total
        )
    }

    pub fn is_loading_more_search(&self, pid: ProviderId, keyword: &str, kind: SearchKind) -> bool {
        self.search
            .loading_more
            .contains(&(pid, keyword.to_string(), kind))
    }

    pub fn load_more_search(
        &mut self,
        pid: ProviderId,
        keyword: String,
        kind: SearchKind,
        cx: &mut Events,
    ) {
        if !self.can_load_more_search(pid, &keyword, kind) {
            return;
        }
        let key = (pid, keyword.clone(), kind);
        if !self.search.loading_more.insert(key.clone()) {
            return;
        }
        let offset = match self.search.results.get(&key) {
            Some(Load::Ready(page)) => page.len() as u32,
            _ => {
                self.search.loading_more.remove(&key);
                return;
            }
        };
        let Some(p) = self.provider(pid) else {
            self.search.loading_more.remove(&key);
            return;
        };
        let limit = page_limit(pid, kind);
        let slots = self.search.slots.clone();
        let epoch = self.search.epoch;
        cx.notify();
        self.io(
            cx,
            async move {
                let _slot = slots.acquire().await?;
                tokio::time::timeout(
                    std::time::Duration::from_secs(20),
                    p.search(&keyword, kind, offset, limit),
                )
                .await?
            },
            move |this, res, cx| {
                if this.search.epoch != epoch {
                    return;
                }
                this.search.loading_more.remove(&key);
                match res {
                    Ok(next) => {
                        let mut added = 0usize;
                        if let Some(Load::Ready(page)) = this.search.results.get_mut(&key) {
                            page.total = page.total.max(next.total);
                            match (&mut page.results, next.results) {
                                (SearchResults::Tracks(dst), SearchResults::Tracks(src)) => {
                                    for item in src {
                                        if !dst.iter().any(|old| old.key == item.key) {
                                            dst.push(item);
                                            added += 1;
                                        }
                                    }
                                }
                                (SearchResults::Playlists(dst), SearchResults::Playlists(src)) => {
                                    for item in src {
                                        if !dst.iter().any(|old| old.id == item.id) {
                                            dst.push(item);
                                            added += 1;
                                        }
                                    }
                                }
                                (SearchResults::Albums(dst), SearchResults::Albums(src)) => {
                                    for item in src {
                                        if !dst.iter().any(|old| old.id == item.id) {
                                            dst.push(item);
                                            added += 1;
                                        }
                                    }
                                }
                                (SearchResults::Artists(dst), SearchResults::Artists(src)) => {
                                    for item in src {
                                        if !dst.iter().any(|old| old.id == item.id) {
                                            dst.push(item);
                                            added += 1;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        if added == 0 {
                            this.search.exhausted.insert(key);
                        }
                    }
                    Err(e) => {
                        cx.emit(AppEvent::Error(e.to_string()));
                    }
                }
            },
        );
    }
}

/// How many results to ask for at once.
fn page_limit(pid: ProviderId, kind: SearchKind) -> u32 {
    let wanted = if kind == SearchKind::Tracks { 100 } else { 60 };
    let most = pid.platform().and_then(|p| p.search_limit);
    most.map_or(wanted, |most| most.min(wanted))
}
