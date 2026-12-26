//! Search page: `搜索 <keyword>` with 单曲 / 歌单 / 专辑 / 歌手 tabs, either one
//! section per platform (全部平台) or a single platform's full results.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{AlbumSummary, ArtistSummary, ProviderId, SearchKind, SearchPage, SearchResults};
use rust_i18n::t;

use super::MonoApp;
use super::dynamic::DynamicExt as _;
use super::home::{GAP, grid_metrics, page_error, playlist_card};
use super::selection::{Marker, Selection};
use super::tracks::{column_header, track_row};
use super::widgets::{cover, cover_round, own_icon, provider_icon, source_pill, sz};
use crate::assets::own;
use crate::state::{AppState, Load, Route};

pub struct SearchListState {
    list: ListState,
    /// (source, keyword, tab, grid columns); source `None` = all platforms.
    key: Option<(Option<ProviderId>, String, SearchKind, usize)>,
    /// Item count of each segment: the header, then one per section.
    segments: Vec<usize>,
}

impl Default for SearchListState {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, sz(600.)),
            key: None,
            segments: Vec::new(),
        }
    }
}

impl SearchListState {
    /// Reset the list for a new search; when only a section's size changed
    /// (a lazily loaded platform finished), splice it so the scroll position
    /// stays put.
    fn sync(&mut self, key: (Option<ProviderId>, String, SearchKind, usize), segments: Vec<usize>) {
        if let Some((source, query, tab, old_cols)) = &self.key
            && (*source, query, *tab) == (key.0, &key.1, key.2)
            && *old_cols != key.3
            && self.segments.len() == segments.len()
        {
            super::dynamic::reflow_grid(&self.list, *old_cols, key.3, segments.iter().sum());
        } else if self.key.as_ref() != Some(&key) || self.segments.len() != segments.len() {
            self.list.reset(segments.iter().sum());
        } else {
            let starts: Vec<usize> = self
                .segments
                .iter()
                .scan(0, |acc, n| {
                    let start = *acc;
                    *acc += n;
                    Some(start)
                })
                .collect();
            // Back to front, so earlier offsets stay valid.
            for i in (0..segments.len()).rev() {
                let old = self.segments[i];
                if segments[i] != old {
                    self.list.splice(starts[i]..starts[i] + old, segments[i]);
                }
            }
        }
        self.key = Some(key);
        self.segments = segments;
    }
}

/// Tracks shown per platform in the all-platforms view.
const SECTION_TRACKS: usize = 5;

/// One platform's results on the page.
struct Section {
    provider: ProviderId,
    result: Load<SearchPage>,
    /// The platform's full track list, so clicking a row queues only that
    /// platform's results.
    tracks: Option<Arc<Vec<mono_core::Track>>>,
    /// All-platforms view: a titled, truncated section.
    grouped: bool,
}

#[derive(Clone, Copy)]
enum Row {
    Header,
    Head(usize),
    Track(usize, usize),
    Grid(usize, usize),
    /// Spinner, error or "no results" of a section.
    Status(usize),
    /// "Load more" button at the end of a single-platform search page.
    LoadMore(usize),
}

impl MonoApp {
    pub(super) fn render_search(
        &mut self,
        keyword: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.state.clone();
        let app = cx.entity().clone();
        let s = self.state.read(cx);
        let kind = s.search_kind;
        let all = s.searching_all();
        let provider = s.search_provider;
        let providers = s.available_providers();
        let platforms = s.search_platforms();
        let (cols, card) = grid_metrics(window);

        let sources = if all {
            platforms.clone()
        } else {
            vec![provider]
        };
        let sections: Vec<Section> = sources
            .into_iter()
            .map(|pid| {
                let result = s.search_result_for(pid, &keyword, kind);
                let tracks = match &result {
                    Load::Ready(SearchPage {
                        results: SearchResults::Tracks(t),
                        ..
                    }) => Some(Arc::new(t.clone())),
                    _ => None,
                };
                Section {
                    provider: pid,
                    result,
                    tracks,
                    grouped: all,
                }
            })
            .collect();

        let mut rows = vec![Row::Header];
        let mut segments = vec![1];
        for (si, sec) in sections.iter().enumerate() {
            let before = rows.len();
            if sec.grouped {
                rows.push(Row::Head(si));
            }
            match &sec.result {
                Load::Ready(page) if !page.is_empty() => {
                    match &page.results {
                        SearchResults::Tracks(t) => {
                            let n = if sec.grouped {
                                t.len().min(SECTION_TRACKS)
                            } else {
                                t.len()
                            };
                            rows.extend((0..n).map(|i| Row::Track(si, i)));
                        }
                        _ => {
                            let n = if sec.grouped {
                                1
                            } else {
                                page.len().div_ceil(cols)
                            };
                            rows.extend((0..n).map(|r| Row::Grid(si, r)));
                        }
                    }
                    if !sec.grouped && s.can_load_more_search(sec.provider, &keyword, kind) {
                        rows.push(Row::LoadMore(si));
                    }
                }
                // The single-source header already says "no results".
                Load::Ready(_) if !sec.grouped => {}
                _ => rows.push(Row::Status(si)),
            }
            segments.push(rows.len() - before);
        }
        self.search_list.sync(
            (
                (!all).then_some(provider),
                keyword.clone(),
                kind,
                if all || kind == SearchKind::Tracks {
                    1
                } else {
                    cols
                },
            ),
            segments,
        );

        let single = (!all).then(|| sections[0].result.clone());
        let show_all_pill = platforms.len() > 1;
        let platform_count = platforms.len();
        // Show successful sources above the virtualized sections, even when
        // their results are below the fold.
        let hits: Vec<_> = sections
            .iter()
            .filter_map(|sec| match &sec.result {
                Load::Ready(page) if all && !page.is_empty() => {
                    Some((sec.provider, page.total.max(page.len() as u64)))
                }
                _ => None,
            })
            .collect();
        let sections = Arc::new(sections);
        let rows = Arc::new(rows);
        list(self.search_list.list.clone(), move |ix, _, cx| {
            let Some(&item) = rows.get(ix) else {
                return div().into_any_element();
            };
            match item {
                Row::Header => header(
                    &state,
                    &keyword,
                    (!all).then_some(provider),
                    &providers,
                    show_all_pill,
                    platform_count,
                    &hits,
                    kind,
                    single.as_ref(),
                    cx,
                )
                .into_any_element(),
                Row::Head(si) => section_head(&state, &sections[si], cx).into_any_element(),
                Row::Track(si, i) => match &sections[si].tracks {
                    Some(tracks) => track_row(&app, &state, tracks, i, None, cx).into_any_element(),
                    None => div().into_any_element(),
                },
                Row::Grid(si, r) => {
                    let sec = &sections[si];
                    let pid = sec.provider;
                    let Load::Ready(page) = &sec.result else {
                        return div().into_any_element();
                    };
                    match &page.results {
                        SearchResults::Tracks(_) => div().into_any_element(),
                        SearchResults::Playlists(items) => {
                            grid_row(row(items, r + 1, cols).map(|p| {
                                playlist_card(&state, pid, p.clone(), card, cx).into_any_element()
                            }))
                        }
                        SearchResults::Albums(items) => grid_row(
                            row(items, r + 1, cols)
                                .map(|a| album_card(&state, pid, a, card, cx).into_any_element()),
                        ),
                        SearchResults::Artists(items) => grid_row(
                            row(items, r + 1, cols)
                                .map(|a| artist_card(&state, pid, a, card, cx).into_any_element()),
                        ),
                    }
                }
                Row::Status(si) => section_status(&state, &sections[si], &keyword, kind, cx),
                Row::LoadMore(si) => {
                    let pid = sections[si].provider;
                    let loading = state.read(cx).is_loading_more_search(pid, &keyword, kind);
                    let state = state.clone();
                    let kw = keyword.clone();
                    div()
                        .w_full()
                        .py_6()
                        .flex()
                        .justify_center()
                        .child(
                            Button::new("search-load-more")
                                .outline()
                                .label(if loading {
                                    t!("common.loading")
                                } else {
                                    t!("common.load_more")
                                })
                                .disabled(loading)
                                .on_click(move |_, _, cx| {
                                    let kw = kw.clone();
                                    state.update(cx, |s, cx| s.load_more_search(pid, kw, kind, cx))
                                }),
                        )
                        .into_any_element()
                }
            }
        })
        .size_full()
        .into_any_element()
    }
}

/// Items of grid row `ix` (list index; row 0 is the header).
pub(super) fn row<T>(items: &[T], ix: usize, cols: usize) -> impl Iterator<Item = &T> {
    items.iter().skip((ix - 1) * cols).take(cols)
}

pub(super) fn grid_row(cards: impl Iterator<Item = AnyElement>) -> AnyElement {
    div()
        .px_8()
        .pt_4()
        .pb(sz(GAP - 16.))
        .child(div().flex().gap(sz(GAP)).children(cards))
        .into_any_element()
}

/// `source` is `None` in the all-platforms view; `result` is the single
/// source's result.
#[allow(clippy::too_many_arguments)]
fn header(
    state: &Entity<AppState>,
    keyword: &str,
    source: Option<ProviderId>,
    providers: &[ProviderId],
    show_all_pill: bool,
    platform_count: usize,
    hits: &[(ProviderId, u64)],
    kind: SearchKind,
    result: Option<&Load<SearchPage>>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let total = match result {
        Some(Load::Ready(page)) => Some(page.total),
        _ => None,
    };
    let tracks = match result {
        Some(Load::Ready(SearchPage {
            results: SearchResults::Tracks(t),
            ..
        })) => Some(Arc::new(t.clone())),
        _ => None,
    };

    // Source pills: 全部平台, then each platform.
    let all_pill = show_all_pill.then(|| {
        let state = state.clone();
        source_pill(
            "search-src-all",
            t!("search.all_platforms"),
            None,
            source.is_none(),
            cx,
            move |_, _, cx| state.update(cx, |s, cx| s.set_search_all(cx)),
        )
    });
    let source_bar =
        h_flex()
            .gap_2()
            .flex_wrap()
            .children(all_pill)
            .children(providers.iter().copied().map(|pid| {
                let state = state.clone();
                source_pill(
                    format!("search-src-{}", pid.key()),
                    pid.name(),
                    None,
                    source == Some(pid),
                    cx,
                    move |_, _, cx| state.update(cx, |s, cx| s.set_search_provider(pid, cx)),
                )
            }));

    let selection = Selection::default();
    let tabs = h_flex()
        .relative()
        .gap(sz(36.))
        .child(selection.indicator("search-kind-indicator", Marker::Underline, theme.primary))
        .children(SearchKind::ALL.into_iter().map(|k| {
            let active = k == kind;
            let state = state.clone();
            v_flex()
                .id(SharedString::from(format!("tab-{}", k.label())))
                .relative()
                .items_center()
                .gap(sz(6.))
                .cursor_pointer()
                .text_lg()
                .font_semibold()
                .when(active, |d| {
                    d.text_color(theme.foreground).child(selection.target())
                })
                .when(!active, |d| {
                    d.text_color(theme.muted_foreground)
                        .hover(|d| d.text_color(theme.foreground))
                })
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_search_kind(k, cx)))
                .child(k.label())
                .child(div().h(sz(3.)).w(sz(20.)))
        }));

    let summary = match (source, total) {
        (None, _) => t!("search.grouped", count = platform_count).into_owned(),
        (Some(pid), Some(n)) => t!("search.results", provider = pid.name(), count = n).into_owned(),
        (Some(pid), None) => t!("search.searching", provider = pid.name()).into_owned(),
    };

    v_flex()
        .w_full()
        .px_8()
        .pt_4()
        .gap_4()
        .child(
            h_flex()
                .items_center()
                .gap_4()
                .child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .text_2xl()
                        .font_bold()
                        .child(t!("search.title"))
                        .child(div().text_color(theme.primary).child(keyword.to_string())),
                )
                .child(source_bar),
        )
        .child(tabs)
        .when(!hits.is_empty(), |d| {
            d.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .children(hits.iter().map(|&(pid, count)| {
                        let state = state.clone();
                        source_pill(
                            format!("search-hit-{}", pid.key()),
                            t!("search.source_hit", provider = pid.name(), count = count),
                            None,
                            false,
                            cx,
                            move |_, _, cx| {
                                state.update(cx, |s, cx| s.set_search_provider(pid, cx))
                            },
                        )
                    })),
            )
        })
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(summary),
                )
                .when_some(tracks, |h, tracks| {
                    let state = state.clone();
                    let empty = tracks.is_empty();
                    h.child(
                        Button::new("search-play-all")
                            .primary()
                            .icon(own_icon(own::PLAY))
                            .label(t!("search.play_all"))
                            .disabled(empty)
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| s.play_list(&tracks, 0, cx))
                            }),
                    )
                }),
        )
        .when(source.is_some() && kind == SearchKind::Tracks, |d| {
            d.child(column_header(cx))
        })
        .when(total == Some(0), |d| {
            d.child(
                div()
                    .py_16()
                    .text_center()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t!("search.empty")),
            )
        })
}

/// A platform's title row in the all-platforms view; "查看全部" opens that
/// platform's full results.
fn section_head(state: &Entity<AppState>, sec: &Section, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let pid = sec.provider;
    let count = match &sec.result {
        Load::Ready(page) if !page.is_empty() => Some(page.total.max(page.len() as u64)),
        _ => None,
    };
    let state = state.clone();
    h_flex()
        .w_full()
        .px_8()
        .pt_8()
        .pb_2()
        .items_center()
        .justify_between()
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(provider_icon(pid).size(sz(18.)))
                .child(div().text_lg().font_bold().child(pid.name()))
                .when_some(count, |d, n| {
                    d.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(t!("search.section_count", count = n).into_owned()),
                    )
                }),
        )
        .when(count.is_some(), |d| {
            d.child(
                h_flex()
                    .id(SharedString::from(format!("search-more-{}", pid.key())))
                    .gap_1()
                    .items_center()
                    .text_sm()
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|d| d.text_color(theme.primary))
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_search_provider(pid, cx))
                    })
                    .child(t!("search.view_all"))
                    .child(Icon::new(IconName::ChevronRight).small()),
            )
        })
}

/// Spinner, error or "no results" for a section. Idle can occur when the
/// available accounts change after submission.
fn section_status(
    state: &Entity<AppState>,
    sec: &Section,
    keyword: &str,
    kind: SearchKind,
    cx: &mut App,
) -> AnyElement {
    let pid = sec.provider;
    let grouped = sec.grouped;
    let spinner = || {
        div()
            .when(grouped, |d| d.py_6())
            .when(!grouped, |d| d.py_20())
            .flex()
            .justify_center()
            .child(Spinner::new().when(!grouped, |s| s.large()))
            .into_any_element()
    };
    match &sec.result {
        Load::Idle => {
            let state = state.clone();
            let keyword = keyword.to_string();
            cx.defer(move |cx| {
                state.update(cx, |s, cx| {
                    s.load_search_from(pid, keyword, kind, false, cx)
                })
            });
            spinner()
        }
        Load::Loading => spinner(),
        Load::Failed(err) if !grouped => page_error(state, err.clone(), cx).into_any_element(),
        Load::Failed(err) => {
            let state = state.clone();
            let keyword = keyword.to_string();
            let muted = cx.theme().muted_foreground;
            h_flex()
                .px_8()
                .py_3()
                .gap_3()
                .items_center()
                .text_sm()
                .text_color(muted)
                .child(Icon::new(IconName::CircleAlert).small())
                .child(div().min_w_0().truncate().child(err.clone()))
                .child(
                    Button::new(SharedString::from(format!("search-retry-{}", pid.key())))
                        .label(t!("home.retry"))
                        .outline()
                        .xsmall()
                        .on_click(move |_, _, cx| {
                            let keyword = keyword.clone();
                            state.update(cx, |s, cx| {
                                s.load_search_from(pid, keyword, kind, true, cx)
                            })
                        }),
                )
                .into_any_element()
        }
        Load::Ready(_) => div()
            .px_8()
            .py_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(t!("search.empty"))
            .into_any_element(),
    }
}

pub(super) fn album_card(
    state: &Entity<AppState>,
    provider: ProviderId,
    a: &AlbumSummary,
    size: f32,
    cx: &App,
) -> impl IntoElement {
    let state = state.clone();
    let id = a.id.clone();
    v_flex()
        .id(SharedString::from(format!("album-{}", a.id)))
        .w(sz(size))
        .gap_1()
        .cursor_pointer()
        .group("card")
        .on_click(move |_, _, cx| {
            let id = id.clone();
            state.update(cx, |s, cx| s.navigate(Route::Album(provider, id), cx))
        })
        .child(cover(a.cover_url.as_deref(), size, cx))
        .child(
            div()
                .mt_1()
                .text_sm()
                .line_clamp(2)
                .group_hover("card", |s| s.text_color(cx.theme().primary))
                .child(a.name.clone()),
        )
        .child(
            div()
                .text_xs()
                .truncate()
                .text_color(cx.theme().muted_foreground)
                .child(a.artist_name.clone()),
        )
        .dynamic_grid_item(SharedString::from(format!(
            "dyn-album-{}-{}",
            provider.key(),
            a.id
        )))
}

pub(super) fn artist_card(
    state: &Entity<AppState>,
    provider: ProviderId,
    a: &ArtistSummary,
    size: f32,
    cx: &App,
) -> impl IntoElement {
    let state = state.clone();
    let id = a.id.clone();
    v_flex()
        .id(SharedString::from(format!("artist-{}", a.id)))
        .w(sz(size))
        .gap_1()
        .items_center()
        .cursor_pointer()
        .group("card")
        .on_click(move |_, _, cx| {
            let id = id.clone();
            state.update(cx, |s, cx| s.navigate(Route::Artist(provider, id), cx))
        })
        .child(cover_round(a.avatar_url.as_deref(), size * 0.86, cx))
        .child(
            div()
                .mt_2()
                .text_sm()
                .truncate()
                .group_hover("card", |s| s.text_color(cx.theme().primary))
                .child(a.name.clone()),
        )
        // Some platforms (Spotify library lists) don't report a count.
        .when(a.album_count > 0, |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("search.album_count", count = a.album_count).into_owned()),
            )
        })
        .dynamic_grid_item(SharedString::from(format!(
            "dyn-artist-{}-{}",
            provider.key(),
            a.id
        )))
}
