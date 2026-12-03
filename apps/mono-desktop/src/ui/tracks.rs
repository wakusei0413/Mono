//! Track list page (playlist / daily / search / local), virtualized with `gpui::list`.

use std::sync::Arc;

use super::widgets::lucide;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _,
};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Capability, ProviderId, Track, format_duration};
use mono_provider_local::LOCAL_ALL_ID;
use rust_i18n::t;

use super::MonoApp;
use super::widgets::{cover, cover_round, own_icon, source_label, source_pill, sz};
use crate::assets::own;
use crate::state::{AppState, ArtistTab, Load, Route, TrackPage};

const ROW_HEIGHT: f32 = 64.;

pub struct TrackListState {
    list: ListState,
    key: Option<(Route, usize)>,
}

impl Default for TrackListState {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, sz(600.)),
            key: None,
        }
    }
}

impl TrackListState {
    pub fn invalidate(&mut self) {
        self.key = None;
    }

    fn sync(&mut self, route: &Route, len: usize) {
        let items = len + 1; // + header
        match &self.key {
            Some((r, old)) if r == route => {
                if *old != len {
                    self.list.splice(1..old + 1, len);
                }
            }
            _ => self.list.reset(items),
        }
        self.key = Some((route.clone(), len));
    }
}

impl MonoApp {
    pub(super) fn render_track_page(
        &mut self,
        route: Route,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.state.clone();
        let app = cx.entity().clone();
        let s = self.state.read(cx);
        // Artist pages can show the album grid instead of the hot songs.
        let albums = match (&route, s.artist_tab) {
            (Route::Artist(pid, id), ArtistTab::Albums) => Some(s.artist_albums(*pid, id)),
            _ => None,
        };
        // Editable user-owned playlist (Local custom playlist, or NetEase / QQ own non-liked playlist).
        let editable_pl: Option<(ProviderId, String)> = match &route {
            Route::Playlist(ProviderId::Local, id) if AppState::is_custom_local_playlist(id) => {
                Some((ProviderId::Local, id.clone()))
            }
            Route::Playlist(pid, id)
                if *pid != ProviderId::Local
                    && s.provider_caps(*pid).has(Capability::PlaylistWrite)
                    && s.account(*pid).is_some_and(|a| {
                        a.owns_playlist(id) && a.liked_playlist().is_none_or(|l| l.id != *id)
                    }) =>
            {
                Some((*pid, id.clone()))
            }
            _ => None,
        };
        let (cols, card) = super::home::grid_metrics(window);
        let artist_more = match (&route, &albums) {
            (Route::Artist(pid, id), None) if s.can_load_more_artist(*pid, id) => Some((
                *pid,
                id.clone(),
                s.is_loading_more_artist(*pid, id),
            )),
            _ => None,
        };
        match s.page(&route) {
            Load::Ready(page) => {
                let body_items = match &albums {
                    Some(Load::Ready(list)) => list.len().div_ceil(cols),
                    Some(_) => 1,
                    None => page.tracks.len() + usize::from(artist_more.is_some()),
                };
                self.track_list.sync(&route, body_items);
                let page = Arc::new(page);
                let page_route = route.clone();
                let albums = albums.map(Arc::new);
                list(self.track_list.list.clone(), move |ix, _, cx| {
                    if ix == 0 {
                        return header(&app, &state, &page_route, &page, cx).into_any_element();
                    }
                    match (&albums, &page_route) {
                        (Some(load), Route::Artist(pid, _)) => match &**load {
                            Load::Ready(list) => super::search::grid_row(
                                super::search::row(list, ix, cols).map(|a| {
                                    super::search::album_card(&state, *pid, a, card, cx)
                                        .into_any_element()
                                }),
                            ),
                            Load::Failed(e) => {
                                super::home::page_error(&state, e.clone(), cx).into_any_element()
                            }
                            _ => div()
                                .py_16()
                                .flex()
                                .justify_center()
                                .child(Spinner::new())
                                .into_any_element(),
                        },
                        _ => {
                            if ix - 1 == page.tracks.len()
                                && let Some((pid, id, loading)) = artist_more.clone()
                            {
                                let state = state.clone();
                                return div()
                                    .w_full()
                                    .py_6()
                                    .flex()
                                    .justify_center()
                                    .child(
                                        Button::new("artist-load-more")
                                            .outline()
                                            .label(if loading {
                                                t!("common.loading")
                                            } else {
                                                t!("common.load_more")
                                            })
                                            .disabled(loading)
                                            .on_click(move |_, _, cx| {
                                                let id = id.clone();
                                                state.update(cx, |s, cx| {
                                                    s.load_more_artist_tracks(pid, id, cx)
                                                })
                                            }),
                                    )
                                    .into_any_element();
                            }
                            track_row(
                                &app,
                                &state,
                                &page.tracks,
                                ix - 1,
                                editable_pl.as_ref().map(|(p, id)| (*p, id.as_str())),
                                cx,
                            )
                            .into_any_element()
                        }
                    }
                })
                .size_full()
                .into_any_element()
            }
            Load::Failed(err) => super::home::page_error(&state, err, cx).into_any_element(),
            Load::Idle | Load::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(Spinner::new().large())
                .into_any_element(),
        }
    }
}

fn header(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    route: &Route,
    page: &Arc<TrackPage>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let collect = collect_button(state, route, page, cx);
    let artist_tab = matches!(route, Route::Artist(..)).then(|| state.read(cx).artist_tab);
    let album_count = match route {
        Route::Artist(pid, id) => state
            .read(cx)
            .artist_albums(*pid, id)
            .ready()
            .map(|l| l.len()),
        _ => None,
    };
    let clear_recent = (route == &Route::Recent && !page.tracks.is_empty()).then(|| {
        let state = state.clone();
        Button::new("clear-recent")
            .icon(lucide("trash"))
            .label(t!("tracks.clear_recent"))
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.clear_recent(cx)))
    });

    // Local music header actions: folder picker / rescan on "全部歌曲", rename / delete on custom local playlists.
    let mut local_actions: Vec<AnyElement> = Vec::new();
    let is_local_all =
        matches!(route, Route::Playlist(ProviderId::Local, id) if id == LOCAL_ALL_ID);
    let local_scanning = state.read(cx).local_scanning;
    let has_local_folders = !state.read(cx).local_folders.is_empty();
    if is_local_all {
        let app_pick = app.clone();
        local_actions.push(
            Button::new("local-header-add")
                .icon(lucide("folder-plus"))
                .label(t!("tracks.add_folder"))
                .outline()
                .on_click(move |_, window, cx| {
                    app_pick.update(cx, |this, cx| this.pick_local_folders(window, cx));
                })
                .into_any_element(),
        );
        if has_local_folders {
            let state_scan = state.clone();
            local_actions.push(
                Button::new("local-header-scan")
                    .icon(lucide("refresh-cw"))
                    .label(if local_scanning {
                        t!("tracks.scanning")
                    } else {
                        t!("tracks.rescan")
                    })
                    .outline()
                    .disabled(local_scanning)
                    .on_click(move |_, _, cx| state_scan.update(cx, |s, cx| s.rescan_local(cx)))
                    .into_any_element(),
            );
        }
    } else if let Route::Playlist(ProviderId::Local, id) = route
        && AppState::is_custom_local_playlist(id)
    {
        let app_ren = app.clone();
        let ren_id = id.clone();
        let cur_title = page.title.raw().unwrap_or_default().to_string();
        local_actions.push(
            Button::new("local-pl-rename")
                .icon(lucide("pencil"))
                .label(t!("tracks.rename"))
                .outline()
                .on_click(move |_, window, cx| {
                    let id = ren_id.clone();
                    let cur = cur_title.clone();
                    app_ren.update(cx, |this, cx| {
                        this.open_rename_local_playlist(id, cur, window, cx)
                    });
                })
                .into_any_element(),
        );
        let state_del = state.clone();
        let del_id = id.clone();
        let del_title = page.title.raw().unwrap_or_default().to_string();
        local_actions.push(
            Button::new("local-pl-delete")
                .icon(lucide("trash"))
                .label(t!("tracks.delete_playlist"))
                .outline()
                .on_click(move |_, window, cx| {
                    let state = state_del.clone();
                    let id = del_id.clone();
                    let name = del_title.clone();
                    window.open_alert_dialog(cx, move |alert, _, _| {
                        let state = state.clone();
                        let id = id.clone();
                        alert
                            .title(t!("tracks.delete_local_playlist_title", name = name))
                            .description(t!("tracks.delete_local_playlist_desc"))
                            .confirm()
                            .ok_text(t!("common.delete"))
                            .ok_variant(ButtonVariant::Danger)
                            .on_ok(move |_, _, cx| {
                                let id = id.clone();
                                state.update(cx, |s, cx| s.delete_local_playlist(id, cx));
                                true
                            })
                    });
                })
                .into_any_element(),
        );
    }

    // 我喜欢的音乐 / 每日推荐 on several platforms: switch with pills (no
    // merged "all" view, so each platform's list stays its own).
    let feed_bar = {
        let s = state.read(cx);
        let routes = s
            .feed_of(route)
            .map(|f| s.feed_routes(f))
            .unwrap_or_default();
        (routes.len() > 1).then(|| {
            h_flex()
                .gap_2()
                .flex_wrap()
                .children(routes.into_iter().map(|(pid, to)| {
                    let state = state.clone();
                    let active = &to == route;
                    source_pill(
                        format!("feed-src-{}", pid.key()),
                        source_label(pid),
                        Some(pid),
                        active,
                        cx,
                        move |_, _, cx| {
                            let to = to.clone();
                            state.update(cx, |s, cx| s.switch_feed(to, cx));
                        },
                    )
                }))
        })
    };

    let tracks = page.tracks.clone();
    let tracks2 = page.tracks.clone();
    let state_play = state.clone();
    let state_shuffle = state.clone();
    let empty = tracks.is_empty();
    let app_empty_pick = app.clone();

    v_flex()
        .w_full()
        .px_8()
        .pt_4()
        .gap_6()
        .children(feed_bar)
        .child(
            h_flex()
                .gap_8()
                .items_end()
                .child(match (&page.cover_url, page.is_liked_list) {
                    (_, true) => div()
                        .size(sz(200.))
                        .flex_none()
                        .rounded(sz(16.))
                        .bg(linear_gradient(
                            135.,
                            linear_color_stop(theme.primary.opacity(0.75), 0.),
                            linear_color_stop(theme.primary, 1.),
                        ))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(white())
                        .child(own_icon(own::HEART_FILL).size(sz(72.)))
                        .into_any_element(),
                    (Some(url), _) if page.round_cover => cover_round(Some(url), 200., cx),
                    (Some(url), _) => cover(Some(url), 200., cx),
                    (None, _) => div()
                        .size(sz(200.))
                        .flex_none()
                        .rounded(sz(16.))
                        .bg(theme.secondary)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.muted_foreground)
                        .child(if is_local_all {
                            lucide("hard-drive").size(sz(64.))
                        } else {
                            lucide("music").size(sz(64.))
                        })
                        .into_any_element(),
                })
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(
                            div()
                                .text_3xl()
                                .font_bold()
                                .line_clamp(2)
                                .child(page.title.display()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(page.subtitle.display()),
                        )
                        .child(
                            h_flex()
                                .mt_6()
                                .gap_3()
                                .child(
                                    Button::new("play-all")
                                        .primary()
                                        .icon(own_icon(own::PLAY))
                                        .label(t!("search.play_all"))
                                        .disabled(empty)
                                        .on_click(move |_, _, cx| {
                                            state_play
                                                .update(cx, |s, cx| s.play_list(&tracks, 0, cx))
                                        }),
                                )
                                .child(
                                    Button::new("shuffle")
                                        .icon(lucide("shuffle"))
                                        .label(t!("tracks.shuffle"))
                                        .disabled(empty)
                                        .on_click(move |_, _, cx| {
                                            state_shuffle
                                                .update(cx, |s, cx| s.play_shuffled(&tracks2, cx))
                                        }),
                                )
                                .children(collect)
                                .children(local_actions)
                                .children(clear_recent),
                        ),
                ),
        )
        .when_some(artist_tab, |d, tab| {
            d.child(artist_tabs(state, tab, page.tracks.len(), album_count, cx))
        })
        .when(artist_tab != Some(ArtistTab::Albums), |d| {
            d.child(column_header(cx))
        })
        .when(empty, |this| {
            this.child(
                v_flex()
                    .py_16()
                    .gap_3()
                    .items_center()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(if is_local_all && !has_local_folders {
                        t!("tracks.local_no_folders")
                    } else if local_scanning && is_local_all {
                        t!("tracks.local_scanning")
                    } else {
                        t!("tracks.empty")
                    })
                    .when(is_local_all && !has_local_folders, |d| {
                        d.child(
                            Button::new("empty-add-folder")
                                .primary()
                                .icon(lucide("folder-plus"))
                                .label(t!("tracks.pick_folder"))
                                .on_click(move |_, window, cx| {
                                    app_empty_pick
                                        .update(cx, |this, cx| this.pick_local_folders(window, cx));
                                }),
                        )
                    }),
            )
        })
}

/// 收藏 / 关注 for a playlist, album or artist page (`None` where it makes
/// no sense: daily, search, own playlists, liked songs, local, signed out).
fn collect_button(
    state: &Entity<AppState>,
    route: &Route,
    page: &Arc<TrackPage>,
    cx: &App,
) -> Option<AnyElement> {
    let s = state.read(cx);
    let (pid, id) = match route {
        Route::Playlist(p, id) | Route::Album(p, id) | Route::Artist(p, id) => (*p, id.as_str()),
        _ => return None,
    };
    if !s.provider_caps(pid).requires_login {
        return None;
    }
    let account = s.account(pid).filter(|a| a.user.is_some())?;
    let (on, label_on, label_off) = match route {
        Route::Playlist(..) => {
            if page.is_liked_list || account.owns_playlist(id) {
                return None;
            }
            (
                account.has_playlist(id),
                t!("tracks.saved"),
                t!("tracks.save"),
            )
        }
        Route::Album(..) => (account.has_album(id), t!("tracks.saved"), t!("tracks.save")),
        _ => (
            account.follows(id),
            t!("tracks.followed"),
            t!("tracks.follow"),
        ),
    };
    let state = state.clone();
    let route = route.clone();
    let page = page.clone();
    Some(
        Button::new("collect")
            .map(|b| {
                if on {
                    b.icon(IconName::Check).label(label_on)
                } else {
                    b.icon(IconName::Plus).label(label_off)
                }
            })
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.toggle_collect(&route, &page, cx)))
            .into_any_element(),
    )
}

/// 热门歌曲 / 专辑 tabs on an artist page (same style as the search tabs).
fn artist_tabs(
    state: &Entity<AppState>,
    current: ArtistTab,
    songs: usize,
    albums: Option<usize>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let tab = |tab: ArtistTab, label: String| {
        let active = tab == current;
        let state = state.clone();
        v_flex()
            .id(SharedString::from(format!("artist-tab-{label}")))
            .items_center()
            .gap(sz(6.))
            .cursor_pointer()
            .text_lg()
            .when(active, |d| d.font_bold().text_color(theme.foreground))
            .when(!active, |d| {
                d.text_color(theme.muted_foreground)
                    .hover(|d| d.text_color(theme.foreground))
            })
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_artist_tab(tab, cx)))
            .child(label)
            .child(
                div()
                    .h(sz(3.))
                    .w(sz(20.))
                    .rounded_full()
                    .when(active, |d| d.bg(theme.primary)),
            )
    };
    h_flex()
        .gap(sz(36.))
        .child(tab(
            ArtistTab::Songs,
            t!("tracks.hot_songs", count = songs).into_owned(),
        ))
        .child(tab(
            ArtistTab::Albums,
            match albums {
                Some(n) => t!("tracks.albums_tab", count = n).into_owned(),
                None => t!("tracks.albums").into_owned(),
            },
        ))
}

/// `# 标题 专辑 喜欢 时长` header shared by every track list.
pub(super) fn column_header(cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .h_9()
        .px_2()
        .gap_4()
        .text_xs()
        .text_color(theme.muted_foreground)
        .border_b_1()
        .border_color(theme.border)
        .child(div().w(sz(36.)).text_center().child("#"))
        .child(div().flex_1().child(t!("tracks.col_title")))
        .child(div().w(sz(240.)).child(t!("tracks.col_album")))
        .child(div().w(sz(40.)).text_center().child(t!("tracks.col_liked")))
        .child(
            div()
                .w(sz(52.))
                .text_right()
                .child(t!("tracks.col_duration")),
        )
        .child(div().w(sz(32.)))
}

/// Shared track action menu used by both the row's `···` ("更多") button and right-click.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_track_menu(
    mut menu: gpui_kit::component::menu::PopupMenu,
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    track: &Track,
    play_fn: impl Fn(&mut App) + Clone + 'static,
    like_fn: impl Fn(&mut App) + Clone + 'static,
    can_like: bool,
    liked: bool,
    can_playlist_write: bool,
    can_radio: bool,
    cur_editable_pl: Option<String>,
) -> gpui_kit::component::menu::PopupMenu {
    let pid = track.key.provider;

    menu = menu.item(
        PopupMenuItem::new(t!("tracks.play"))
            .icon(IconName::Play)
            .on_click(move |_, _, cx| play_fn(cx)),
    );
    {
        let state = state.clone();
        let t = track.clone();
        menu = menu.item(
            PopupMenuItem::new(t!("tracks.play_next"))
                .icon(lucide("list-plus"))
                .on_click(move |_, _, cx| {
                    let t = t.clone();
                    state.update(cx, |s, cx| s.play_next(t, cx));
                }),
        );
    }
    if can_radio {
        let state = state.clone();
        let t = track.clone();
        menu = menu.item(
            PopupMenuItem::new(t!("tracks.similar_radio"))
                .icon(lucide("radio"))
                .on_click(move |_, _, cx| {
                    let t = t.clone();
                    state.update(cx, |s, cx| s.start_similar_radio(t, cx));
                }),
        );
    }
    if can_like {
        menu = menu.item(
            PopupMenuItem::new(if liked {
                t!("player.unlike")
            } else {
                t!("player.like")
            })
            .icon(IconName::Heart)
            .on_click(move |_, _, cx| like_fn(cx)),
        );
    }
    if can_playlist_write || cur_editable_pl.is_some() {
        menu = menu.item(PopupMenuItem::separator());
        if can_playlist_write {
            let app = app.clone();
            let t = track.clone();
            menu = menu.item(
                PopupMenuItem::new(t!("player.add_to_playlist"))
                    .icon(lucide("list-music"))
                    .on_click(move |_, window, cx| {
                        let t = t.clone();
                        app.update(cx, |this, cx| this.open_add_to_playlist(t, window, cx));
                    }),
            );
        }
        if let Some(pl_id) = cur_editable_pl {
            let state = state.clone();
            let tid = track.id().to_string();
            menu = menu.item(
                PopupMenuItem::new(t!("tracks.remove_from_playlist"))
                    .icon(lucide("trash"))
                    .on_click(move |_, _, cx| {
                        let pl_id = pl_id.clone();
                        let tid = tid.clone();
                        state.update(cx, |s, cx| {
                            s.remove_track_from_playlist(pid, pl_id, tid, cx);
                        });
                    }),
            );
        }
    }
    let has_album = !track.album.id.is_empty();
    let first_artist = track.artists.first().filter(|a| !a.id.is_empty()).cloned();
    if has_album || first_artist.is_some() {
        menu = menu.item(PopupMenuItem::separator());
        if has_album {
            let state = state.clone();
            let album_id = track.album.id.clone();
            menu = menu.item(
                PopupMenuItem::new(t!("player.view_album"))
                    .icon(lucide("disc-3"))
                    .on_click(move |_, _, cx| {
                        let id = album_id.clone();
                        state.update(cx, |s, cx| s.navigate(Route::Album(pid, id), cx));
                    }),
            );
        }
        if let Some(artist) = first_artist {
            let state = state.clone();
            let artist_id = artist.id;
            menu = menu.item(
                PopupMenuItem::new(t!("player.view_artist", name = artist.name))
                    .icon(lucide("mic-vocal"))
                    .on_click(move |_, _, cx| {
                        let id = artist_id.clone();
                        state.update(cx, |s, cx| s.navigate(Route::Artist(pid, id), cx));
                    }),
            );
        }
    }
    menu
}

pub(super) fn track_row(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    tracks: &Arc<Vec<Track>>,
    ix: usize,
    editable_playlist: Option<(ProviderId, &str)>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let Some(track) = tracks.get(ix) else {
        return div().into_any_element();
    };
    let s = state.read(cx);
    let pid = track.key.provider;
    let caps = s.provider_caps(pid);
    let is_current = s.current_track().is_some_and(|t| t.key == track.key);
    let playing = is_current && s.is_playing();
    let liked = s.is_liked(track);
    let progress_pct = s.track_progress_pct(&track.key);
    let can_like = caps.has(Capability::Like);
    let can_playlist_write = caps.has(Capability::PlaylistWrite);
    let can_radio = caps.has(Capability::Radio);
    let cur_editable_pl: Option<String> = editable_playlist
        .filter(|(p, _)| *p == pid)
        .map(|(_, id)| id.to_string());
    let accent = theme.primary;
    let row_id = SharedString::from(format!("row-{}-{}", ix, track.id()));

    let play = {
        let state = state.clone();
        let tracks = tracks.clone();
        move |cx: &mut App| state.update(cx, |s, cx| s.play_list(&tracks, ix, cx))
    };
    let play_row = play.clone();
    let play_btn = play.clone();
    let play_ctx = play.clone();
    let like = {
        let state = state.clone();
        let track = track.clone();
        move |cx: &mut App| state.update(cx, |s, cx| s.toggle_like(&track, cx))
    };
    let like_btn = like.clone();
    let like_ctx = like.clone();

    let btn_app = app.clone();
    let btn_state = state.clone();
    let btn_track = track.clone();
    let btn_cur_pl = cur_editable_pl.clone();

    let ctx_app = app.clone();
    let ctx_state = state.clone();
    let ctx_track = track.clone();
    let ctx_cur_pl = cur_editable_pl.clone();

    div()
        .px_8()
        .child(
            h_flex()
                .id(row_id)
                .group("row")
                .h(sz(ROW_HEIGHT))
                .px_2()
                .gap_4()
                .items_center()
                .rounded(theme.radius)
                .when(is_current, |r| r.bg(theme.list_active))
                .hover(|r| r.bg(theme.list_hover))
                .cursor_pointer()
                .on_click(move |ev, _, cx| {
                    // Single click plays; ignore the 2nd click of a double click.
                    if ev.click_count() <= 1 {
                        play_row(cx);
                    }
                })
                // Index / play button
                .child(
                    div()
                        .id("ix")
                        .w(sz(36.))
                        .flex()
                        .justify_center()
                        .text_sm()
                        .text_color(if is_current {
                            accent
                        } else {
                            theme.muted_foreground
                        })
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            play(cx);
                        })
                        .child(div().group_hover("row", |s| s.invisible()).map(|d| {
                            if playing {
                                d.child(lucide("volume-2").small().text_color(accent))
                            } else {
                                d.child(format!("{:02}", ix + 1))
                            }
                        }))
                        .child(
                            div()
                                .absolute()
                                .invisible()
                                .group_hover("row", |s| s.visible())
                                .text_color(theme.foreground)
                                .child(own_icon(own::PLAY).small()),
                        )
                        .relative(),
                )
                .child(cover(track.album.cover_url.as_deref(), 44., cx))
                // Title + artists
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .truncate()
                                        .when(is_current, |d| d.text_color(accent))
                                        .child(track.name.clone()),
                                )
                                .when_some(track.alias.clone(), |h, alias| {
                                    h.child(
                                        div()
                                            .text_sm()
                                            .truncate()
                                            .text_color(theme.muted_foreground)
                                            .child(alias),
                                    )
                                }),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .when(track.vip, |h| {
                                    h.child(Tag::danger().outline().xsmall().child("VIP"))
                                })
                                .when_some(progress_pct, |h, pct| {
                                    h.child(
                                        Tag::secondary()
                                            .outline()
                                            .xsmall()
                                            .child(t!("tracks.progress_pct", pct = pct).into_owned()),
                                    )
                                })
                                .child({
                                    let state = state.clone();
                                    let artist = track.artists.first().map(|a| a.id.clone());
                                    let provider = track.key.provider;
                                    div()
                                        .id("artist")
                                        .truncate()
                                        .when(artist.as_ref().is_some_and(|a| !a.is_empty()), |d| {
                                            d.cursor_pointer()
                                                .hover(|d| d.text_color(theme.foreground))
                                        })
                                        .on_click(move |_, _, cx| {
                                            if let Some(id) =
                                                artist.clone().filter(|a| !a.is_empty())
                                            {
                                                cx.stop_propagation();
                                                state.update(cx, |s, cx| {
                                                    s.navigate(Route::Artist(provider, id), cx)
                                                });
                                            }
                                        })
                                        .child(track.artist_names())
                                }),
                        ),
                )
                .child({
                    let state = state.clone();
                    let album = track.album.id.clone();
                    let provider = track.key.provider;
                    div().w(sz(240.)).min_w_0().child(
                        div()
                            .id("album")
                            .text_sm()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .when(!album.is_empty(), |d| {
                                d.cursor_pointer().hover(|d| d.text_color(theme.foreground))
                            })
                            .on_click(move |_, _, cx| {
                                if !album.is_empty() {
                                    cx.stop_propagation();
                                    let id = album.clone();
                                    state.update(cx, |s, cx| {
                                        s.navigate(Route::Album(provider, id), cx)
                                    });
                                }
                            })
                            .child(track.album.name.clone()),
                    )
                })
                .child(
                    div()
                        .id("like")
                        .w(sz(40.))
                        .flex()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            like(cx);
                        })
                        .child(if liked {
                            own_icon(own::HEART_FILL).text_color(accent)
                        } else {
                            Icon::new(IconName::Heart).text_color(theme.muted_foreground)
                        }),
                )
                .child(
                    div()
                        .w(sz(52.))
                        .text_right()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(format_duration(track.duration_ms)),
                )
                .child(
                    div()
                        .w(sz(32.))
                        .flex()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            Button::new(SharedString::from(format!(
                                "row-more-{ix}-{}",
                                track.id()
                            )))
                            .ghost()
                            .xsmall()
                            .icon(lucide("ellipsis"))
                            .tooltip(t!("player.more"))
                            .dropdown_menu_with_anchor(
                                Anchor::BottomRight,
                                move |menu, _, _| {
                                    build_track_menu(
                                        menu,
                                        &btn_app,
                                        &btn_state,
                                        &btn_track,
                                        play_btn.clone(),
                                        like_btn.clone(),
                                        can_like,
                                        liked,
                                        can_playlist_write,
                                        can_radio,
                                        btn_cur_pl.clone(),
                                    )
                                },
                            ),
                        ),
                )
                .context_menu(move |menu, _, _| {
                    build_track_menu(
                        menu,
                        &ctx_app,
                        &ctx_state,
                        &ctx_track,
                        play_ctx.clone(),
                        like_ctx.clone(),
                        can_like,
                        liked,
                        can_playlist_write,
                        can_radio,
                        ctx_cur_pl.clone(),
                    )
                }),
        )
        .into_any_element()
}
