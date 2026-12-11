//! Merged library pages (歌单 / 专辑 / 歌手): one responsive cover-card grid
//! across every signed-in platform, with a 创建的 / 收藏的 sub-page for
//! playlists and a source filter instead of one sidebar entry per platform.

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{
    AlbumSummary, ArtistSummary, HybridPlaylistRecord, PlaylistSummary, ProviderId, format_count,
};
use rust_i18n::t;

use super::MonoApp;
use super::home::{GAP, grid_metrics};
use super::search::{album_card, artist_card};
use super::selection::{Marker, Selection};
use super::widgets::{cover, own_icon, provider_icon, source_label, source_pill, sz};
use crate::assets::own;
use crate::state::{AppState, PlaylistTab, Route};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LibraryKind {
    Playlists,
    Albums,
    Artists,
}

impl LibraryKind {
    fn title(self) -> String {
        match self {
            Self::Playlists => t!("library.playlists").into_owned(),
            Self::Albums => t!("library.albums").into_owned(),
            Self::Artists => t!("library.artists").into_owned(),
        }
    }
}

/// One card on a library page.
enum Item {
    /// The playlist and whether to show its creator.
    Playlist(PlaylistSummary, bool),
    Album(AlbumSummary),
    Artist(ArtistSummary),
}

/// Platform logo in a small disc, overlaid on a card when the grid mixes
/// several platforms.
fn source_badge(pid: ProviderId) -> impl IntoElement {
    div()
        .absolute()
        .top(sz(8.))
        .left(sz(8.))
        .size(sz(22.))
        .rounded_full()
        .bg(white().opacity(0.92))
        .shadow_sm()
        .flex()
        .items_center()
        .justify_center()
        .child(
            provider_icon(pid)
                .size(sz(14.))
                .text_color(rgb(pid.color())),
        )
}

impl MonoApp {
    pub(super) fn render_library(
        &mut self,
        kind: LibraryKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.state.clone();
        let app = cx.entity().clone();
        let (_, card) = grid_metrics(window);
        let s = self.state.read(cx);
        let theme = cx.theme();
        let tab = s.playlist_tab;

        let all: Vec<(ProviderId, Item)> = match kind {
            LibraryKind::Playlists => s
                .library_playlists(tab)
                .into_iter()
                .map(|(pid, p)| (pid, Item::Playlist(p, tab == PlaylistTab::Collected)))
                .collect(),
            LibraryKind::Albums => s
                .library_albums()
                .into_iter()
                .map(|(pid, a)| (pid, Item::Album(a)))
                .collect(),
            LibraryKind::Artists => s
                .library_artists()
                .into_iter()
                .map(|(pid, a)| (pid, Item::Artist(a)))
                .collect(),
        };
        let hybrid_lists: Vec<HybridPlaylistRecord> =
            if kind == LibraryKind::Playlists && tab == PlaylistTab::Created {
                s.hybrid_playlists.clone()
            } else {
                Vec::new()
            };
        let hybrid_count = s.hybrid_playlists.len();
        let tab_counts = (kind == LibraryKind::Playlists).then(|| {
            (
                s.library_playlists(PlaylistTab::Created).len() + hybrid_count,
                s.library_playlists(PlaylistTab::Collected).len(),
            )
        });

        // Sources present on this (sub-)page, in display order.
        let mut sources: Vec<ProviderId> = Vec::new();
        for (pid, _) in &all {
            if !sources.contains(pid) {
                sources.push(*pid);
            }
        }
        // A filter that matches nothing here falls back to 全部.
        let filter = s.library_source.filter(|f| sources.contains(f));
        let show_hybrids = filter.is_none() && !hybrid_lists.is_empty();
        let mixed =
            filter.is_none() && (sources.len() > 1 || (show_hybrids && !sources.is_empty()));
        let shown: Vec<(ProviderId, Item)> = all
            .into_iter()
            .filter(|(pid, _)| filter.is_none_or(|f| f == *pid))
            .collect();
        let count = shown.len() + if show_hybrids { hybrid_lists.len() } else { 0 };

        // 新建歌单: always offer Mono cross-platform hybrid playlist plus any writable platforms.
        let creators: Vec<ProviderId> =
            if kind == LibraryKind::Playlists && tab == PlaylistTab::Created {
                s.playlist_creators()
                    .into_iter()
                    .filter(|p| filter.is_none_or(|f| f == *p))
                    .collect()
            } else {
                Vec::new()
            };

        let mut cards: Vec<AnyElement> = Vec::with_capacity(count);
        if show_hybrids {
            for pl in hybrid_lists {
                let id = pl.id.clone();
                let el = hybrid_playlist_card(&state, pl, card, cx).into_any_element();
                cards.push(
                    div()
                        .id(SharedString::from(format!("lib-hybrid-{id}")))
                        .relative()
                        .child(el)
                        .when(mixed, |d| d.child(hybrid_source_badge(cx)))
                        .into_any_element(),
                );
            }
        }
        for (pid, item) in shown {
            let (key, el) = match item {
                Item::Playlist(p, show_creator) => (
                    format!("pl-{}", p.id),
                    collection_playlist_card(&state, pid, p, show_creator, card, cx)
                        .into_any_element(),
                ),
                Item::Album(a) => (
                    format!("al-{}", a.id),
                    album_card(&state, pid, &a, card, cx).into_any_element(),
                ),
                Item::Artist(a) => (
                    format!("ar-{}", a.id),
                    artist_card(&state, pid, &a, card, cx).into_any_element(),
                ),
            };
            cards.push(
                div()
                    .id(SharedString::from(format!("lib-{}-{key}", pid.key())))
                    .relative()
                    .child(el)
                    .when(mixed, |d| d.child(source_badge(pid)))
                    .into_any_element(),
            );
        }

        let empty_hint = match (kind, tab) {
            (LibraryKind::Playlists, PlaylistTab::Created) if !creators.is_empty() => {
                t!("library.empty_created_playlists")
            }
            (LibraryKind::Playlists, PlaylistTab::Collected) => t!("library.empty_saved_playlists"),
            (LibraryKind::Albums, _) => t!("library.empty_saved_albums"),
            (LibraryKind::Artists, _) => t!("library.empty_followed_artists"),
            _ => t!("library.empty"),
        };

        // 创建的 / 收藏的 sub-page tabs (same style as the search tabs).
        let tabs = tab_counts.map(|(created, collected)| {
            let selection = Selection::default();
            h_flex()
                .relative()
                .gap(sz(36.))
                .child(selection.indicator(
                    "library-tab-indicator",
                    Marker::Underline,
                    theme.primary,
                ))
                .children(
                    [
                        (PlaylistTab::Created, t!("library.created"), created),
                        (PlaylistTab::Collected, t!("library.saved"), collected),
                    ]
                    .into_iter()
                    .map(|(t, label, n)| {
                        let active = t == tab;
                        let state = state.clone();
                        v_flex()
                            .id(SharedString::from(format!("lib-tab-{label}")))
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
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| s.set_playlist_tab(t, cx))
                            })
                            .child(
                                h_flex().gap_1().items_baseline().child(label).child(
                                    div()
                                        .text_xs()
                                        .font_normal()
                                        .text_color(theme.muted_foreground)
                                        .child(n.to_string()),
                                ),
                            )
                            .child(div().h(sz(3.)).w(sz(20.)))
                    }),
                )
        });

        // Source filter pills: only when the page mixes platforms.
        let pill = |id: String, label: String, icon: Option<ProviderId>, to: Option<ProviderId>| {
            let state = state.clone();
            source_pill(
                format!("lib-src-{id}"),
                label,
                icon,
                filter == to,
                cx,
                move |_, _, cx| state.update(cx, |s, cx| s.set_library_source(to, cx)),
            )
        };
        let source_bar = (sources.len() > 1).then(|| {
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(pill("all".into(), t!("library.all").into(), None, None))
                .children(sources.iter().map(|&pid| {
                    pill(
                        pid.key().to_string(),
                        source_label(pid),
                        Some(pid),
                        Some(pid),
                    )
                }))
        });

        let create_button = if kind == LibraryKind::Playlists && tab == PlaylistTab::Created {
            if creators.is_empty() {
                Some(
                    Button::new("create-playlist")
                        .outline()
                        .small()
                        .icon(IconName::Plus)
                        .label(t!("library.new_playlist"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_create_hybrid_playlist(None, window, cx)
                        }))
                        .into_any_element(),
                )
            } else {
                let many = creators.clone();
                Some(
                    Button::new("create-playlist")
                        .outline()
                        .small()
                        .icon(IconName::Plus)
                        .label(t!("library.new_playlist"))
                        .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                            let app_hybrid = app.clone();
                            menu = menu.item(
                                PopupMenuItem::new(t!("library.hybrid_playlist"))
                                    .icon(own_icon(own::LOGO))
                                    .on_click(move |_, window, cx| {
                                        app_hybrid.update(cx, |this, cx| {
                                            this.open_create_hybrid_playlist(None, window, cx)
                                        })
                                    }),
                            );
                            menu = menu.separator();
                            for &pid in &many {
                                let app = app.clone();
                                let label = if pid == ProviderId::Local {
                                    t!("library.local_playlist").into_owned()
                                } else {
                                    pid.name().to_string()
                                };
                                menu = menu.item(
                                    PopupMenuItem::new(label).icon(provider_icon(pid)).on_click(
                                        move |_, window, cx| {
                                            app.update(cx, |this, cx| {
                                                this.open_create_playlist(pid, None, window, cx)
                                            })
                                        },
                                    ),
                                );
                            }
                            menu
                        })
                        .into_any_element(),
                )
            }
        } else {
            None
        };

        let subtitle = match (filter, sources.as_slice()) {
            (Some(pid), _) | (None, &[pid]) => t!(
                "library.count_source",
                count = count,
                source = source_label(pid)
            )
            .into_owned(),
            (None, []) => t!("library.count", count = count).into_owned(),
            (None, many) => t!(
                "library.count_platforms",
                count = count,
                platforms = many.len()
            )
            .into_owned(),
        };

        div()
            .id(SharedString::from(format!("library-{}", kind.title())))
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .px_8()
                    .pt_4()
                    .pb_10()
                    .gap_5()
                    .child(
                        h_flex()
                            .items_end()
                            .justify_between()
                            .gap_4()
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(div().text_2xl().font_bold().child(kind.title()))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(theme.muted_foreground)
                                            .child(subtitle),
                                    ),
                            )
                            .children(create_button),
                    )
                    .children(tabs)
                    .children(source_bar)
                    .child(
                        div()
                            .w_full()
                            .when(cards.is_empty(), |d| {
                                d.child(
                                    div()
                                        .py_16()
                                        .text_center()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(empty_hint),
                                )
                            })
                            .when(!cards.is_empty(), |d| {
                                d.child(div().flex().flex_wrap().gap(sz(GAP)).children(cards))
                            })
                            .with_animation(
                                (
                                    "library-grid",
                                    (tab as usize)
                                        | (filter.map_or(0, |pid| pid as usize + 1) << 1),
                                ),
                                Animation::new(super::motion::spec::PAGE.duration())
                                    .with_easing(super::motion::spec::PAGE.easing),
                                |grid, t| grid.opacity(super::motion::lerp(0.74, 1., t)),
                            ),
                    ),
            )
            .into_any_element()
    }
}

// Square cover card for a user-created or subscribed playlist.
fn collection_playlist_card(
    state: &Entity<AppState>,
    provider: ProviderId,
    p: PlaylistSummary,
    show_creator: bool,
    size: f32,
    cx: &App,
) -> impl IntoElement {
    let state = state.clone();
    let id = p.id.clone();
    let show_play_count = p.play_count > 0;
    let creator = show_creator
        .then(|| {
            p.creator
                .as_ref()
                .map(|c| c.nickname.trim())
                .filter(|n| !n.is_empty())
                .map(str::to_string)
        })
        .flatten();
    let subtitle = match (creator, p.track_count) {
        (Some(c), n) if n > 0 => Some(format!("{c} · {}", t!("common.track_count", count = n))),
        (Some(c), _) => Some(c),
        (None, n) if n > 0 => Some(t!("common.track_count", count = n).into_owned()),
        _ => None,
    };

    v_flex()
        .id(SharedString::from(format!(
            "pl-card-{}-{}",
            provider.key(),
            p.id
        )))
        .w(sz(size))
        .gap_1()
        .cursor_pointer()
        .group("card")
        .on_click(move |_, _, cx| {
            let id = id.clone();
            state.update(cx, |s, cx| s.navigate(Route::Playlist(provider, id), cx))
        })
        .child(
            div()
                .relative()
                .child(cover(p.cover_url.as_deref(), size, cx))
                .when(show_play_count, |d| {
                    d.child(
                        h_flex()
                            .absolute()
                            .top_2()
                            .right_2()
                            .px_2()
                            .py(sz(2.))
                            .gap_1()
                            .rounded_full()
                            .bg(black().opacity(0.35))
                            .text_color(white())
                            .text_xs()
                            .items_center()
                            .child(Icon::new(IconName::Play).xsmall())
                            .child(format_count(p.play_count)),
                    )
                }),
        )
        .child(
            div()
                .mt_1()
                .text_sm()
                .line_clamp(2)
                .group_hover("card", |s| s.text_color(cx.theme().primary))
                .child(p.name),
        )
        .when_some(subtitle, |d, sub| {
            d.child(
                div()
                    .text_xs()
                    .truncate()
                    .text_color(cx.theme().muted_foreground)
                    .child(sub),
            )
        })
}

fn hybrid_source_badge(cx: &App) -> impl IntoElement {
    div()
        .absolute()
        .top(sz(8.))
        .left(sz(8.))
        .size(sz(22.))
        .rounded_full()
        .bg(white().opacity(0.92))
        .shadow_sm()
        .flex()
        .items_center()
        .justify_center()
        .child(
            own_icon(own::LOGO)
                .size(sz(14.))
                .text_color(cx.theme().primary),
        )
}

fn hybrid_playlist_card(
    state: &Entity<AppState>,
    pl: HybridPlaylistRecord,
    size: f32,
    cx: &App,
) -> impl IntoElement {
    let state = state.clone();
    let id = pl.id.clone();
    let cover_url = pl.tracks.iter().find_map(|t| t.album.cover_url.clone());
    let subtitle = t!(
        "page.hybrid_subtitle",
        count = t!("common.track_count", count = pl.tracks.len())
    )
    .into_owned();

    v_flex()
        .id(SharedString::from(format!("hybrid-card-{}", pl.id)))
        .w(sz(size))
        .gap_1()
        .cursor_pointer()
        .group("card")
        .on_click(move |_, _, cx| {
            let id = id.clone();
            state.update(cx, |s, cx| s.navigate(Route::HybridPlaylist(id), cx))
        })
        .child(cover(cover_url.as_deref(), size, cx))
        .child(
            div()
                .mt_1()
                .text_sm()
                .line_clamp(2)
                .group_hover("card", |s| s.text_color(cx.theme().primary))
                .child(pl.name),
        )
        .child(
            div()
                .text_xs()
                .truncate()
                .text_color(cx.theme().muted_foreground)
                .child(subtitle),
        )
}
