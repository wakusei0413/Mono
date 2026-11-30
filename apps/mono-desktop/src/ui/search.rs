//! Search page: `搜索 <keyword>` with provider switcher + 单曲 / 歌单 / 专辑 / 歌手 tabs.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{AlbumSummary, ArtistSummary, ProviderId, SearchKind, SearchPage, SearchResults};
use rust_i18n::t;

use super::MonoApp;
use super::home::{GAP, grid_metrics, page_error, playlist_card};
use super::tracks::{column_header, track_row};
use super::widgets::{cover, cover_round, own_icon, sz};
use crate::assets::own;
use crate::state::{AppState, Load, Route};

pub struct SearchListState {
    list: ListState,
    key: Option<(ProviderId, String, SearchKind, usize, usize)>,
}

impl Default for SearchListState {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, sz(600.)),
            key: None,
        }
    }
}

impl SearchListState {
    fn sync(
        &mut self,
        provider: ProviderId,
        keyword: &str,
        kind: SearchKind,
        items: usize,
        cols: usize,
    ) {
        let key = (provider, keyword.to_string(), kind, items, cols);
        if self.key.as_ref() != Some(&key) {
            self.list.reset(items);
            self.key = Some(key);
        }
    }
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
        let provider = s.search_provider;
        let providers = s.available_providers();
        let result = s.search_result(&keyword, kind);
        let (cols, card) = grid_metrics(window);

        // Item 0 is the header; then one item per track, or per grid row.
        let body_items = match &result {
            Load::Ready(page) => match &page.results {
                SearchResults::Tracks(t) => t.len(),
                _ => page.len().div_ceil(cols),
            },
            _ => 1,
        };
        self.search_list
            .sync(provider, &keyword, kind, 1 + body_items, cols);

        let result = Arc::new(result);
        // Shared once so a row click can queue the whole result list.
        let tracks: Option<Arc<Vec<mono_core::Track>>> = match &*result {
            Load::Ready(SearchPage {
                results: SearchResults::Tracks(t),
                ..
            }) => Some(Arc::new(t.clone())),
            _ => None,
        };
        list(self.search_list.list.clone(), move |ix, _, cx| {
            if ix == 0 {
                return header(&state, &keyword, provider, &providers, kind, &result, cx)
                    .into_any_element();
            }
            match &*result {
                Load::Ready(page) => match &page.results {
                    SearchResults::Tracks(_) => match &tracks {
                        Some(tracks) => {
                            track_row(&app, &state, tracks, ix - 1, None, cx).into_any_element()
                        }
                        None => div().into_any_element(),
                    },
                    SearchResults::Playlists(items) => grid_row(row(items, ix, cols).map(|p| {
                        playlist_card(&state, provider, p.clone(), card, cx).into_any_element()
                    })),
                    SearchResults::Albums(items) => grid_row(
                        row(items, ix, cols)
                            .map(|a| album_card(&state, provider, a, card, cx).into_any_element()),
                    ),
                    SearchResults::Artists(items) => grid_row(
                        row(items, ix, cols)
                            .map(|a| artist_card(&state, provider, a, card, cx).into_any_element()),
                    ),
                },
                Load::Failed(err) => page_error(&state, err.clone(), cx).into_any_element(),
                Load::Idle | Load::Loading => div()
                    .py_20()
                    .flex()
                    .justify_center()
                    .child(Spinner::new().large())
                    .into_any_element(),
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

fn header(
    state: &Entity<AppState>,
    keyword: &str,
    provider: ProviderId,
    providers: &[ProviderId],
    kind: SearchKind,
    result: &Arc<Load<SearchPage>>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let total = match &**result {
        Load::Ready(page) => Some(page.total),
        _ => None,
    };
    let tracks = match &**result {
        Load::Ready(SearchPage {
            results: SearchResults::Tracks(t),
            ..
        }) => Some(Arc::new(t.clone())),
        _ => None,
    };

    // Provider switcher pills (NetEase / QQ Music / Local)
    let source_bar = h_flex()
        .gap_2()
        .children(providers.iter().copied().map(|pid| {
            let active = pid == provider;
            let state = state.clone();
            div()
                .id(SharedString::from(format!("search-src-{}", pid.key())))
                .px_3()
                .py_1()
                .rounded_full()
                .text_sm()
                .cursor_pointer()
                .border_1()
                .when(active, |d| {
                    d.bg(theme.primary)
                        .border_color(theme.primary)
                        .text_color(theme.primary_foreground)
                        .font_semibold()
                })
                .when(!active, |d| {
                    d.border_color(theme.border)
                        .text_color(theme.muted_foreground)
                        .hover(|d| d.bg(theme.secondary).text_color(theme.foreground))
                })
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_search_provider(pid, cx)))
                .child(pid.name())
        }));

    let tabs = h_flex()
        .gap(sz(36.))
        .children(SearchKind::ALL.into_iter().map(|k| {
            let active = k == kind;
            let state = state.clone();
            v_flex()
                .id(SharedString::from(format!("tab-{}", k.label())))
                .items_center()
                .gap(sz(6.))
                .cursor_pointer()
                .text_lg()
                .when(active, |d| d.font_bold().text_color(theme.foreground))
                .when(!active, |d| {
                    d.text_color(theme.muted_foreground)
                        .hover(|d| d.text_color(theme.foreground))
                })
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_search_kind(k, cx)))
                .child(k.label())
                .child(
                    div()
                        .h(sz(3.))
                        .w(sz(20.))
                        .rounded_full()
                        .when(active, |d| d.bg(theme.primary)),
                )
        }));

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
                        .gap_2()
                        .text_2xl()
                        .font_bold()
                        .child(t!("search.title"))
                        .child(div().text_color(theme.primary).child(keyword.to_string())),
                )
                .child(source_bar),
        )
        .child(tabs)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(match total {
                            Some(n) => t!("search.results", provider = provider.name(), count = n)
                                .into_owned(),
                            None => t!("search.searching", provider = provider.name()).into_owned(),
                        }),
                )
                .when_some(tracks.clone(), |h, tracks| {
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
        .when(kind == SearchKind::Tracks, |d| d.child(column_header(cx)))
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
}
