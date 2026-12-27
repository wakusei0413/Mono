//! The home page: an endless feed that mixes the playlists and songs of every
//! platform, under each platform's entry to its daily songs.

use std::collections::{BTreeMap, HashSet};

use mono_core::{Capability, HomeSection, PlaylistSummary, ProviderId, Track, is_unsupported};

use super::{AppState, Events, Load, Route};

/// A platform that brought nothing new this many times in a row is left out.
const DRY_LIMIT: u8 = 3;

/// One card of the feed.
#[derive(Debug, Clone, PartialEq)]
pub enum HomeItem {
    Playlist(ProviderId, PlaylistSummary),
    Track(Track),
}

impl HomeItem {
    pub fn provider(&self) -> ProviderId {
        match self {
            Self::Playlist(id, _) => *id,
            Self::Track(t) => t.key.provider,
        }
    }

    fn identity(&self) -> (ProviderId, bool, String) {
        match self {
            Self::Playlist(id, p) => (*id, true, p.id.clone()),
            Self::Track(t) => (t.key.provider, false, t.key.id.clone()),
        }
    }
}

/// What has been loaded below the platforms' own home pages.
#[derive(Default)]
pub(super) struct HomeStream {
    more: Vec<HomeItem>,
    /// Batches asked for so far.
    page: u32,
    /// Platforms still answering, and what the others brought.
    pending: usize,
    round: BTreeMap<ProviderId, Vec<HomeItem>>,
    dry: BTreeMap<ProviderId, u8>,
    /// Answers to requests made before a reset are dropped.
    generation: u64,
}

impl HomeStream {
    pub(super) fn reset(&mut self) {
        *self = Self {
            generation: self.generation + 1,
            ..Self::default()
        };
    }
}

/// What the home page shows right now.
#[derive(Debug, Default)]
pub struct HomeFeed {
    /// Platforms on the page, in display order.
    pub platforms: Vec<ProviderId>,
    /// The entry to each platform's daily songs: (platform, title, subtitle).
    pub heroes: Vec<(ProviderId, String, String)>,
    /// Every platform's cards, mixed. Only grows until a refresh.
    pub items: Vec<HomeItem>,
    /// A platform has nothing to show yet.
    pub loading: bool,
    pub loading_more: bool,
    /// [`AppState::load_more_home`] can bring more.
    pub can_load_more: bool,
    /// Platforms that have nothing to show because loading failed.
    pub failed: Vec<(ProviderId, String)>,
}

/// Merge lists so that each one is spread evenly over the whole result,
/// however long it is: no platform is left with a run of its own at the end.
fn spread<T>(lists: Vec<Vec<T>>) -> Vec<T> {
    let mut placed: Vec<(f32, T)> = lists
        .into_iter()
        .flat_map(|list| {
            let len = list.len() as f32;
            list.into_iter()
                .enumerate()
                .map(move |(i, item)| ((i as f32 + 0.5) / len, item))
        })
        .collect();
    // Stable: equal places keep the order of the lists.
    placed.sort_by(|a, b| a.0.total_cmp(&b.0));
    placed.into_iter().map(|(_, item)| item).collect()
}

/// The cards of a platform's sections, playlists and songs mixed.
fn items_of(id: ProviderId, sections: &[HomeSection]) -> Vec<HomeItem> {
    let (mut playlists, mut tracks) = (Vec::new(), Vec::new());
    for section in sections {
        match section {
            HomeSection::DailyHero { .. } => {}
            HomeSection::PlaylistGrid { items, .. } => {
                playlists.extend(items.iter().map(|p| HomeItem::Playlist(id, p.clone())));
            }
            HomeSection::TrackGrid { items, .. } => {
                tracks.extend(items.iter().cloned().map(HomeItem::Track));
            }
        }
    }
    spread(vec![playlists, tracks])
}

impl AppState {
    /// Signed-in platforms with a home page; the default platform while
    /// nobody is signed in.
    pub fn home_platforms(&self) -> Vec<ProviderId> {
        let has_home = |id: &ProviderId| self.provider_caps(*id).has(Capability::Home);
        let mut platforms: Vec<ProviderId> = self
            .signed_in()
            .into_iter()
            .map(|(id, _)| id)
            .filter(has_home)
            .collect();
        for (&id, account) in &self.accounts {
            if id != ProviderId::LOCAL
                && !platforms.contains(&id)
                && !account.provider.capabilities().requires_login
                && has_home(&id)
            {
                platforms.push(id);
            }
        }
        if platforms.is_empty() {
            platforms.extend(Some(self.primary()).filter(has_home));
        }
        platforms
    }

    pub fn home_feed(&self) -> HomeFeed {
        let mut feed = HomeFeed {
            platforms: self.home_platforms(),
            loading_more: self.home_stream.pending > 0,
            ..Default::default()
        };
        let mut columns = Vec::new();
        for &id in &feed.platforms {
            match self.home.get(&id) {
                Some(Load::Ready(sections)) => {
                    for section in sections {
                        if let HomeSection::DailyHero { title, subtitle } = section {
                            feed.heroes.push((id, title.clone(), subtitle.clone()));
                        }
                    }
                    columns.push(items_of(id, sections));
                }
                Some(Load::Failed(e)) => feed.failed.push((id, e.clone())),
                _ => feed.loading = true,
            }
        }
        feed.can_load_more = !feed.loading
            && feed
                .platforms
                .iter()
                .any(|id| self.home_stream.dry.get(id).is_none_or(|n| *n < DRY_LIMIT));
        let mut seen = HashSet::new();
        feed.items = spread(columns);
        feed.items.extend(self.home_stream.more.iter().cloned());
        feed.items.retain(|item| seen.insert(item.identity()));
        feed
    }

    /// Ask every platform for the next batch of the feed: more of its
    /// recommendations, and songs similar to one already there.
    pub fn load_more_home(&mut self, cx: &mut Events) {
        let feed = self.home_feed();
        if feed.loading_more || !feed.can_load_more {
            return;
        }
        let page = self.home_stream.page;
        self.home_stream.page += 1;
        let generation = self.home_stream.generation;
        for &id in &feed.platforms {
            if self
                .home_stream
                .dry
                .get(&id)
                .is_some_and(|n| *n >= DRY_LIMIT)
            {
                continue;
            }
            let Some(p) = self.provider(id) else {
                continue;
            };
            let radio = self.provider_caps(id).has(Capability::Radio);
            let seed = self.home_seed(id, &feed.items, page);
            self.home_stream.pending += 1;
            self.io(
                cx,
                async move {
                    let (more, similar) = tokio::join!(p.home_more(page), async {
                        match radio {
                            true => p.radio(seed.as_deref()).await,
                            false => Ok(Vec::new()),
                        }
                    });
                    let playlists = match more {
                        Ok(sections) => items_of(id, &sections),
                        Err(e) => {
                            if !is_unsupported(&e) {
                                log::warn!("{}: more recommendations: {e}", id.key());
                            }
                            Vec::new()
                        }
                    };
                    let similar = similar.unwrap_or_else(|e| {
                        log::warn!("{}: similar songs: {e}", id.key());
                        Vec::new()
                    });
                    log::debug!(
                        "{}: home batch {page}: {} recommended, {} similar",
                        id.key(),
                        playlists.len(),
                        similar.len()
                    );
                    Ok(spread(vec![
                        playlists,
                        similar.into_iter().map(HomeItem::Track).collect(),
                    ]))
                },
                move |this, res, _| {
                    if this.home_stream.generation == generation {
                        this.finish_home_batch(id, res.unwrap_or_default());
                    }
                },
            );
        }
        cx.notify();
    }

    /// A song to find similar ones of. What the user likes and today's picks
    /// come first; songs already in the feed only stand in when there are
    /// none, as following recommendations of recommendations drifts away.
    fn home_seed(&self, id: ProviderId, items: &[HomeItem], page: u32) -> Option<String> {
        let mut seeds: Vec<&str> = self
            .account(id)
            .map(|a| a.liked.iter().map(String::as_str).collect())
            .unwrap_or_default();
        seeds.sort_unstable();
        let daily = self.page(&Route::Daily(id));
        if let Load::Ready(daily) = &daily {
            seeds.extend(daily.tracks.iter().map(|t| t.key.id.as_str()));
        }
        if seeds.is_empty() {
            seeds.extend(items.iter().filter_map(|item| match item {
                HomeItem::Track(t) if t.key.provider == id => Some(t.key.id.as_str()),
                _ => None,
            }));
        }
        // Jump around the list instead of walking it in order.
        let at = (page as usize).wrapping_mul(7919).wrapping_add(3);
        (!seeds.is_empty()).then(|| seeds[at % seeds.len()].to_string())
    }

    /// Append a batch once every platform has answered, so that they mix.
    fn finish_home_batch(&mut self, id: ProviderId, items: Vec<HomeItem>) {
        let mut seen: HashSet<_> = self
            .home_feed()
            .items
            .iter()
            .map(HomeItem::identity)
            .collect();
        let fresh: Vec<_> = items
            .into_iter()
            .filter(|item| seen.insert(item.identity()))
            .collect();
        let stream = &mut self.home_stream;
        let dry = stream.dry.entry(id).or_default();
        *dry = if fresh.is_empty() { *dry + 1 } else { 0 };
        stream.round.insert(id, fresh);
        stream.pending -= 1;
        if stream.pending == 0 {
            let lists = std::mem::take(&mut stream.round).into_values().collect();
            stream.more.extend(spread(lists));
        }
    }

    /// Reload every platform on the home page and start the feed over.
    pub(super) fn load_home(&mut self, cx: &mut Events) {
        self.home_stream.reset();
        for id in self.home_platforms() {
            self.load_home_of(id, cx);
        }
    }

    /// Load the platforms that have nothing to show.
    pub(super) fn ensure_home(&mut self, cx: &mut Events) {
        for id in self.home_platforms() {
            if matches!(
                self.home.get(&id),
                None | Some(Load::Idle | Load::Failed(_))
            ) {
                self.load_home_of(id, cx);
            }
        }
    }

    /// The daily pages the home page is showing, which caches must keep.
    pub(super) fn shown_dailies(&self) -> Vec<Route> {
        if self.route != Route::Home {
            return Vec::new();
        }
        self.home_platforms()
            .into_iter()
            .map(Route::Daily)
            .collect()
    }

    pub(super) fn load_home_of(&mut self, id: ProviderId, cx: &mut Events) {
        let Some(p) = self.provider(id) else {
            return;
        };
        // The hero shows today's daily picks as a cover deck.
        if self.provider_caps(id).has(Capability::Daily) {
            self.ensure_loaded(&Route::Daily(id), false, cx);
        }
        if !matches!(self.home.get(&id), Some(Load::Ready(_))) {
            let cached = self.db.load_collection::<Vec<HomeSection>>(id, "home");
            self.home
                .insert(id, cached.map_or(Load::Loading, Load::Ready));
        }
        self.account_io(
            id,
            cx,
            async move { p.home().await },
            move |this, res, _| match res {
                Ok(sections) => {
                    let _ = this.db.save_collection(id, "home", &sections);
                    this.home.insert(id, Load::Ready(sections));
                }
                // A failed refresh keeps what is already shown.
                Err(_) if matches!(this.home.get(&id), Some(Load::Ready(_))) => {}
                Err(e) => {
                    this.home.insert(id, Load::Failed(e.to_string()));
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::spread;

    #[test]
    fn spread_leaves_no_run_at_the_end() {
        let mixed = spread(vec![vec!['a'; 6], vec!['b'; 2]]);
        assert_eq!(mixed.iter().collect::<String>(), "aabaaaba");
    }
}
