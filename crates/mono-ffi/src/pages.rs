//! What the app shows besides the player: pages, the library, search, lyrics,
//! comments, the queue and settings. Each part is sent only when it changed.

use std::collections::HashSet;
use std::sync::Arc;

use mono_core::{
    AlbumSummary, ArtistSummary, ChartSummary, Comment, CommentPage, HomeSection, Lyrics,
    PlaylistSummary, ProviderId, SearchKind, SearchResults, Track, TrackKey, format_count,
};
use mono_runtime::lyrics_engine::{LyricCharUnit, PreparedLine, PreparedLyrics, has_lyric_content};
use mono_runtime::state::{AppState, Events, Feed, Load, Route, SleepTimer, TrackPage};

use crate::models::{AudioQuality, LoadStatus, TrackItem};
use crate::{SOURCE, Session};

/// A page of the app. The app keeps its own back stack of these.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum PageRoute {
    Home,
    Daily,
    Radio,
    Liked,
    Recent,
    Charts,
    Library,
    Playlist { id: String },
    Album { id: String },
    Artist { id: String },
    Search { keyword: String },
}

impl PageRoute {
    /// `None` while the account data that leads to the page is missing.
    pub(crate) fn resolve(&self, app: &AppState) -> Option<Route> {
        Some(match self {
            Self::Home => Route::Home,
            Self::Daily => Route::Daily(SOURCE),
            Self::Radio => Route::Radio(SOURCE),
            Self::Liked => {
                app.feed_routes(Feed::Liked)
                    .into_iter()
                    .find(|(pid, _)| *pid == SOURCE)?
                    .1
            }
            Self::Recent => Route::Recent,
            Self::Charts => Route::Charts,
            Self::Library => Route::Playlists,
            Self::Playlist { id } => Route::Playlist(SOURCE, id.clone()),
            Self::Album { id } => Route::Album(SOURCE, id.clone()),
            Self::Artist { id } => Route::Artist(SOURCE, id.clone()),
            Self::Search { keyword } => Route::Search(keyword.clone()),
        })
    }

    fn has_tracks(&self) -> bool {
        !matches!(
            self,
            Self::Home | Self::Charts | Self::Library | Self::Search { .. }
        )
    }
}

/// A playlist, album, artist or chart in a grid or list.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CardItem {
    pub route: PageRoute,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub cover_url: Option<String>,
    pub track_count: u32,
    /// Formatted, e.g. `12.3万`.
    pub play_count: Option<String>,
}

impl From<&PlaylistSummary> for CardItem {
    fn from(p: &PlaylistSummary) -> Self {
        Self {
            route: PageRoute::Playlist { id: p.id.clone() },
            id: p.id.clone(),
            title: p.name.clone(),
            subtitle: p
                .creator
                .as_ref()
                .map(|c| c.nickname.clone())
                .unwrap_or_default(),
            cover_url: p.cover_url.clone(),
            track_count: p.track_count as u32,
            play_count: (p.play_count > 0).then(|| format_count(p.play_count)),
        }
    }
}

impl From<&AlbumSummary> for CardItem {
    fn from(a: &AlbumSummary) -> Self {
        Self {
            route: PageRoute::Album { id: a.id.clone() },
            id: a.id.clone(),
            title: a.name.clone(),
            subtitle: a.artist_name.clone(),
            cover_url: a.cover_url.clone(),
            track_count: a.track_count as u32,
            play_count: None,
        }
    }
}

impl From<&ArtistSummary> for CardItem {
    fn from(a: &ArtistSummary) -> Self {
        Self {
            route: PageRoute::Artist { id: a.id.clone() },
            id: a.id.clone(),
            title: a.name.clone(),
            subtitle: String::new(),
            cover_url: a.avatar_url.clone(),
            track_count: 0,
            play_count: None,
        }
    }
}

impl From<&ChartSummary> for CardItem {
    // NetEase's charts are ordinary playlists.
    fn from(c: &ChartSummary) -> Self {
        Self {
            route: PageRoute::Playlist { id: c.id.clone() },
            id: c.id.clone(),
            title: c.name.clone(),
            subtitle: c.update_hint.clone().unwrap_or_default(),
            cover_url: c.cover_url.clone(),
            track_count: 0,
            play_count: (c.play_count > 0).then(|| format_count(c.play_count)),
        }
    }
}

fn cards<'a, T: 'a>(items: impl IntoIterator<Item = &'a T>) -> Vec<CardItem>
where
    CardItem: From<&'a T>,
{
    items.into_iter().map(CardItem::from).collect()
}

fn track_items(tracks: &[Track]) -> Vec<TrackItem> {
    tracks.iter().map(TrackItem::from).collect()
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PageState {
    pub route: PageRoute,
    pub status: LoadStatus,
    pub title: String,
    pub subtitle: String,
    pub cover_url: Option<String>,
    pub tracks: Vec<TrackItem>,
    /// Collected or followed; `None` when the page cannot be collected.
    pub collected: Option<bool>,
    /// The user's own playlist: its songs can be removed.
    pub owned: bool,
    /// Albums of an artist page.
    pub albums: Vec<CardItem>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HomeSectionItem {
    pub title: String,
    pub cards: Vec<CardItem>,
    pub tracks: Vec<TrackItem>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HomeState {
    pub status: LoadStatus,
    /// Today's songs, for the deck of covers at the top.
    pub daily: Vec<TrackItem>,
    pub sections: Vec<HomeSectionItem>,
}

#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct LibraryState {
    pub liked: Option<CardItem>,
    pub created: Vec<CardItem>,
    pub collected: Vec<CardItem>,
    pub albums: Vec<CardItem>,
    pub artists: Vec<CardItem>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ChartsState {
    pub status: LoadStatus,
    pub charts: Vec<CardItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SearchTab {
    Tracks,
    Playlists,
    Albums,
    Artists,
}

impl From<SearchTab> for SearchKind {
    fn from(tab: SearchTab) -> Self {
        match tab {
            SearchTab::Tracks => Self::Tracks,
            SearchTab::Playlists => Self::Playlists,
            SearchTab::Albums => Self::Albums,
            SearchTab::Artists => Self::Artists,
        }
    }
}

impl From<SearchKind> for SearchTab {
    fn from(kind: SearchKind) -> Self {
        match kind {
            SearchKind::Tracks => Self::Tracks,
            SearchKind::Playlists => Self::Playlists,
            SearchKind::Albums => Self::Albums,
            SearchKind::Artists => Self::Artists,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SearchState {
    pub keyword: String,
    pub tab: SearchTab,
    pub status: LoadStatus,
    pub tracks: Vec<TrackItem>,
    pub cards: Vec<CardItem>,
    pub loading_more: bool,
    pub can_load_more: bool,
}

/// A word or syllable: a range of UTF-16 units of its line.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LyricWordItem {
    pub start: u32,
    pub len: u32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LyricLineItem {
    pub start_ms: u64,
    pub text: String,
    /// Empty when the line has no word timing.
    pub words: Vec<LyricWordItem>,
    pub translation: Option<String>,
    pub romaji: Option<String>,
    pub background: Option<String>,
    pub background_words: Vec<LyricWordItem>,
    /// The second voice of a duet, or right-to-left text.
    pub align_end: bool,
    pub rtl: bool,
}

impl From<&PreparedLine> for LyricLineItem {
    fn from(l: &PreparedLine) -> Self {
        let words = |units: &[LyricCharUnit]| {
            units
                .iter()
                .map(|u| LyricWordItem {
                    start: u.utf16_start,
                    len: u.utf16_len,
                })
                .collect()
        };
        Self {
            start_ms: (l.start_sec * 1000.0).round() as u64,
            text: l.text.clone(),
            words: words(&l.units),
            translation: l.translation.clone(),
            romaji: l.romaji.clone(),
            background: l.bg_text.clone(),
            background_words: words(&l.bg_units),
            align_end: l.is_duet_secondary || l.is_rtl,
            rtl: l.is_rtl,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LyricsState {
    pub status: LoadStatus,
    /// Drawn by the stage; empty when there is nothing to sing.
    pub lines: Vec<LyricLineItem>,
    /// Added to the position before looking up a line.
    pub offset_ms: i64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CommentItem {
    pub id: String,
    pub nickname: String,
    pub avatar_url: Option<String>,
    pub content: String,
    pub time_ms: u64,
    pub liked_count: u64,
    pub liked: bool,
    pub location: Option<String>,
    pub reply_to: Option<String>,
}

impl From<&Comment> for CommentItem {
    fn from(c: &Comment) -> Self {
        Self {
            id: c.id.clone(),
            nickname: c.user.nickname.clone(),
            avatar_url: c.user.avatar_url.clone(),
            content: c.content.clone(),
            time_ms: c.time_ms,
            liked_count: c.liked_count,
            liked: c.liked,
            location: c.location.clone(),
            reply_to: c
                .reply_to
                .as_ref()
                .map(|(name, text)| format!("@{name}: {text}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CommentsState {
    pub status: LoadStatus,
    pub total: u64,
    pub hot: Vec<CommentItem>,
    pub latest: Vec<CommentItem>,
    pub has_more: bool,
    pub loading_more: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SettingsState {
    pub quality: AudioQuality,
    /// What the current track can be played in; empty when unknown.
    pub track_qualities: Vec<AudioQuality>,
    pub autoplay: bool,
    pub show_translation: bool,
    pub show_romaji: bool,
    /// Minutes until the sleep timer stops the music.
    pub sleep_minutes: Option<u32>,
    pub sleep_after_track: bool,
    pub cache_limit_mb: u64,
}

/// What the app was last told.
#[derive(Default)]
pub(crate) struct Sent {
    shown: Option<PageRoute>,
    page: Option<SentPage>,
    home: Option<(LoadStatus, Vec<HomeSection>, Tracks)>,
    library: Option<(Vec<PlaylistSummary>, Vec<AlbumSummary>, Vec<ArtistSummary>)>,
    liked: Option<HashSet<String>>,
    charts: Option<(LoadStatus, Vec<ChartSummary>)>,
    search: Option<SentSearch>,
    pub suggestions_for: Option<String>,
    queue: Option<(Vec<TrackKey>, u32)>,
    lyrics: Option<(LoadStatus, Option<Arc<Lyrics>>, i64)>,
    comments: Option<(LoadStatus, CommentPage, bool)>,
    settings: Option<SettingsState>,
}

#[derive(PartialEq)]
struct SentPage {
    route: PageRoute,
    status: LoadStatus,
    subtitle: String,
    tracks: Tracks,
    collected: Option<bool>,
    albums: usize,
}

/// Compared by identity: the core replaces the list when it changes.
struct Tracks(Arc<Vec<Track>>);

impl PartialEq for Tracks {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(PartialEq)]
struct SentSearch {
    keyword: String,
    kind: SearchKind,
    status: LoadStatus,
    count: usize,
    loading_more: bool,
    can_load_more: bool,
}

impl Session {
    pub(crate) fn open(&mut self, route: PageRoute, cx: &mut Events) {
        if self.sent.shown.as_ref() != Some(&route) {
            // The app may have dropped the page meanwhile: send it again.
            self.sent.page = None;
        }
        self.sent.shown = Some(route.clone());
        if let Some(target) = route.resolve(&self.app) {
            let kind = self.app.search_kind;
            let search_again = matches!((&route, &self.sent.search),
                (PageRoute::Search { keyword }, Some(sent)) if sent.keyword == *keyword);
            if matches!(route, PageRoute::Search { .. }) {
                self.app.search_all = false;
                self.app.search_provider = SOURCE;
            }
            if self.app.route != target {
                self.app.navigate(target, cx);
                if search_again {
                    // Coming back to the results: keep their tab.
                    self.app.set_search_kind(kind, cx);
                }
            } else if let PageRoute::Search { keyword } = &route {
                self.app
                    .load_search_from(SOURCE, keyword.clone(), kind, false, cx);
            } else if matches!(self.app.page(&target), Load::Failed(_))
                || (route == PageRoute::Home && matches!(self.app.home, Load::Failed(_)))
                || (route == PageRoute::Charts
                    && matches!(self.app.chart_list(SOURCE), Load::Failed(_)))
            {
                self.app.refresh(cx);
            }
        }
        // `changed` is private to the runtime; navigating to the same page is silent.
        self.publish_pages();
    }

    /// The page on screen, with its route in the core.
    pub(crate) fn shown_page(&self, route: &PageRoute) -> Option<(Route, TrackPage)> {
        let route = route.resolve(&self.app)?;
        let page = self.app.page(&route).ready()?.clone();
        Some((route, page))
    }

    pub(crate) fn publish_pages(&mut self) {
        self.publish_page();
        self.publish_home();
        self.publish_library();
        self.publish_charts();
        self.publish_search();
        self.publish_queue();
        self.publish_lyrics();
        self.publish_comments();
        self.publish_settings();
    }

    fn publish_page(&mut self) {
        let Some(shown) = self.sent.shown.clone().filter(PageRoute::has_tracks) else {
            return;
        };
        let Some(route) = shown.resolve(&self.app) else {
            return;
        };
        if self.app.route != route {
            // The liked list became known after it was opened.
            self.app.navigate(route.clone(), &mut Events::default());
        }
        if shown == PageRoute::Recent
            && let Some(sent) = &self.sent.page
            && sent.route == shown
            && *sent.tracks.0 == self.app.recent
        {
            return;
        }
        let load = self.app.page(&route);
        let mut status = LoadStatus::of(&load);
        let old = self.sent.page.as_ref().filter(|p| p.route == shown);
        self.verify_url(&mut status, old.map(|p| &p.status));
        let page = load.ready();
        let account = self.app.account(SOURCE);
        let signed_in = account.is_some_and(|a| a.user.is_some());
        let owned = matches!(&route, Route::Playlist(_, id) if account.is_some_and(|a| a.owns_playlist(id)));
        let collected = account
            .filter(|_| signed_in && !owned)
            .and_then(|a| match &route {
                Route::Playlist(_, id) => Some(a.has_playlist(id)),
                Route::Album(_, id) => Some(a.has_album(id)),
                Route::Artist(_, id) => Some(a.follows(id)),
                _ => None,
            });
        let albums = match &route {
            Route::Artist(pid, id) => self.app.artist_albums(*pid, id),
            _ => Load::Idle,
        };
        let sent = SentPage {
            route: shown.clone(),
            status: status.clone(),
            subtitle: page.map(|p| p.subtitle.display()).unwrap_or_default(),
            tracks: Tracks(match page {
                Some(p) => p.tracks.clone(),
                // One shared empty list, so that a waiting page stays equal.
                None => old.map(|p| p.tracks.0.clone()).unwrap_or_default(),
            }),
            collected,
            albums: albums.ready().map_or(0, Vec::len),
        };
        if self.sent.page.as_ref() == Some(&sent) {
            return;
        }
        self.listener.on_page(PageState {
            route: shown,
            status,
            title: page.map(|p| p.title.display()).unwrap_or_default(),
            subtitle: sent.subtitle.clone(),
            cover_url: page.and_then(|p| p.cover_url.clone()),
            tracks: page.map(|p| track_items(&p.tracks)).unwrap_or_default(),
            collected,
            owned,
            albums: albums.ready().map(cards).unwrap_or_default(),
        });
        self.sent.page = Some(sent);
    }

    fn publish_home(&mut self) {
        let status = LoadStatus::of(&self.app.home);
        let empty = Vec::new();
        let sections = self.app.home.ready().unwrap_or(&empty);
        let daily = match self.app.page(&Route::Daily(SOURCE)) {
            Load::Ready(page) => Tracks(page.tracks),
            _ => match self.sent.home.take() {
                Some((s, list, tracks)) => {
                    self.sent.home = Some((s, list, Tracks(tracks.0.clone())));
                    tracks
                }
                None => Tracks(Default::default()),
            },
        };
        if self
            .sent
            .home
            .as_ref()
            .is_some_and(|(s, list, d)| *s == status && list == sections && *d == daily)
        {
            return;
        }
        self.listener.on_home(HomeState {
            status: status.clone(),
            daily: track_items(&daily.0),
            sections: sections
                .iter()
                .filter_map(|s| match s {
                    // The app always shows its own entry to the daily songs.
                    HomeSection::DailyHero { .. } => None,
                    HomeSection::PlaylistGrid { title, items } => Some(HomeSectionItem {
                        title: title.clone(),
                        cards: cards(items),
                        tracks: Vec::new(),
                    }),
                    HomeSection::TrackGrid { title, items } => Some(HomeSectionItem {
                        title: title.clone(),
                        cards: Vec::new(),
                        tracks: track_items(items),
                    }),
                })
                .collect(),
        });
        self.sent.home = Some((status, sections.clone(), daily));
    }

    fn publish_library(&mut self) {
        let Some(account) = self.app.account(SOURCE) else {
            return;
        };
        if self.sent.liked.as_ref() != Some(&account.liked) {
            self.listener
                .on_liked(account.liked.iter().cloned().collect());
            self.sent.liked = Some(account.liked.clone());
        }
        if self.sent.library.as_ref().is_some_and(|(p, al, ar)| {
            *p == account.playlists
                && *al == account.saved_albums
                && *ar == account.followed_artists
        }) {
            return;
        }
        let (created, collected) = account.split_playlists();
        self.listener.on_library(LibraryState {
            liked: account.liked_playlist().map(|p| CardItem {
                route: PageRoute::Liked,
                ..CardItem::from(p)
            }),
            created: cards(created),
            collected: cards(collected),
            albums: cards(&account.saved_albums),
            artists: cards(&account.followed_artists),
        });
        self.sent.library = Some((
            account.playlists.clone(),
            account.saved_albums.clone(),
            account.followed_artists.clone(),
        ));
    }

    fn publish_charts(&mut self) {
        if self.sent.shown != Some(PageRoute::Charts) {
            return;
        }
        let load = self.app.chart_list(SOURCE);
        let status = LoadStatus::of(&load);
        let list = load.ready().cloned().unwrap_or_default();
        let now = (status, list);
        if self.sent.charts.as_ref() == Some(&now) {
            return;
        }
        self.listener.on_charts(ChartsState {
            status: now.0.clone(),
            charts: cards(&now.1),
        });
        self.sent.charts = Some(now);
    }

    fn publish_search(&mut self) {
        if let Some(keyword) = &self.sent.suggestions_for
            && let Load::Ready(list) = self.app.suggestions(keyword)
        {
            self.listener.on_suggestions(keyword.clone(), list);
            self.sent.suggestions_for = None;
        }
        let Route::Search(keyword) = self.app.route.clone() else {
            return;
        };
        let kind = self.app.search_kind;
        let page = self.app.search_result_for(SOURCE, &keyword, kind);
        let mut status = LoadStatus::of(&page);
        let old = self
            .sent
            .search
            .as_ref()
            .filter(|s| s.keyword == keyword && s.kind == kind);
        self.verify_url(&mut status, old.map(|s| &s.status));
        let sent = SentSearch {
            status: status.clone(),
            count: page.ready().map_or(0, |p| p.len()),
            loading_more: self.app.is_loading_more_search(SOURCE, &keyword, kind),
            can_load_more: self.app.can_load_more_search(SOURCE, &keyword, kind),
            keyword,
            kind,
        };
        if self.sent.search.as_ref() == Some(&sent) {
            return;
        }
        let (mut tracks, mut found) = (Vec::new(), Vec::new());
        match page.ready().map(|p| &p.results) {
            Some(SearchResults::Tracks(v)) => tracks = track_items(v),
            Some(SearchResults::Playlists(v)) => found = cards(v),
            Some(SearchResults::Albums(v)) => found = cards(v),
            Some(SearchResults::Artists(v)) => found = cards(v),
            None => {}
        }
        self.listener.on_search(SearchState {
            keyword: sent.keyword.clone(),
            tab: kind.into(),
            status,
            tracks,
            cards: found,
            loading_more: sent.loading_more,
            can_load_more: sent.can_load_more,
        });
        self.sent.search = Some(sent);
    }

    /// The verification page is handed out once: keep it while the same
    /// failure is on screen.
    fn verify_url(&self, status: &mut LoadStatus, shown: Option<&LoadStatus>) {
        if let LoadStatus::Failed { verify_url, .. } = status {
            *verify_url = self
                .app
                .provider(SOURCE)
                .and_then(|p| p.take_verification_url())
                .or_else(|| match shown {
                    Some(LoadStatus::Failed { verify_url, .. }) => verify_url.clone(),
                    _ => None,
                });
        }
    }

    fn publish_queue(&mut self) {
        let tracks = self.app.queue.tracks();
        let index = self.app.queue.current_index().unwrap_or(0) as u32;
        if self.sent.queue.as_ref().is_some_and(|(keys, i)| {
            *i == index
                && keys.len() == tracks.len()
                && keys.iter().eq(tracks.iter().map(|t| &t.key))
        }) {
            return;
        }
        self.listener.on_queue(track_items(tracks), index);
        self.sent.queue = Some((tracks.iter().map(|t| t.key.clone()).collect(), index));
    }

    fn publish_lyrics(&mut self) {
        let status = LoadStatus::of(&self.app.lyrics);
        let lyrics = self.app.lyrics.ready().cloned();
        let offset = self.app.lyric_offset_ms;
        if let Some((s, l, o)) = &self.sent.lyrics
            && *s == status
            && *o == offset
            && l.as_ref().map(Arc::as_ptr) == lyrics.as_ref().map(Arc::as_ptr)
        {
            return;
        }
        let prepared = lyrics
            .as_deref()
            .filter(|l| has_lyric_content(l.lines.iter().map(|line| line.text.as_str())))
            .map(|l| Arc::new(PreparedLyrics::from_core(l)));
        let lines = prepared
            .iter()
            .flat_map(|l| &l.lines)
            .map(LyricLineItem::from)
            .collect();
        *crate::lyrics::CURRENT.lock().unwrap() = prepared;
        self.listener.on_lyrics(LyricsState {
            status: status.clone(),
            lines,
            offset_ms: offset,
        });
        self.sent.lyrics = Some((status, lyrics, offset));
    }

    fn publish_comments(&mut self) {
        let status = LoadStatus::of(&self.app.comments);
        let empty = CommentPage::default();
        let page = self.app.comments.ready().unwrap_or(&empty);
        let more = self.app.comments_loading_more;
        if self
            .sent
            .comments
            .as_ref()
            .is_some_and(|(s, p, m)| *s == status && *m == more && p == page)
        {
            return;
        }
        self.listener.on_comments(CommentsState {
            status: status.clone(),
            total: page.total,
            hot: page.hot.iter().map(CommentItem::from).collect(),
            latest: page.comments.iter().map(CommentItem::from).collect(),
            has_more: page.has_more,
            loading_more: more,
        });
        self.sent.comments = Some((status, page.clone(), more));
    }

    fn publish_settings(&mut self) {
        let app = &self.app;
        let now = SettingsState {
            quality: app.settings.quality.into(),
            track_qualities: app
                .track_qualities
                .iter()
                .flatten()
                .map(|q| (*q).into())
                .collect(),
            autoplay: app.settings.autoplay,
            show_translation: app.settings.show_lyric_translation,
            show_romaji: app.settings.show_lyric_romaji,
            sleep_minutes: app
                .sleep_remaining()
                .map(|left| left.as_secs().div_ceil(60) as u32),
            sleep_after_track: app.sleep == SleepTimer::AfterTrack,
            cache_limit_mb: app.settings.audio_cache_mb,
        };
        if self.sent.settings.as_ref() == Some(&now) {
            return;
        }
        self.listener.on_settings(now.clone());
        self.sent.settings = Some(now);
    }
}

/// NetEase is the only platform of the app for now.
pub(crate) fn provider_of(key: &str) -> ProviderId {
    ProviderId::ALL
        .into_iter()
        .find(|p| p.key() == key)
        .unwrap_or(SOURCE)
}
