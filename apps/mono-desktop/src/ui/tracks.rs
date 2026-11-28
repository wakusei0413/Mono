//! Track list page (playlist / daily / search / local), virtualized with `gpui::list`.

use std::sync::Arc;

use super::widgets::lucide;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _,
};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{ProviderId, Track, format_duration};
use mono_provider_local::LOCAL_ALL_ID;

use super::MonoApp;
use super::widgets::{cover, cover_round, own_icon, sz};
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
        let custom_local_pl_id: Option<String> = match &route {
            Route::Playlist(ProviderId::Local, id) if AppState::is_custom_local_playlist(id) => {
                Some(id.clone())
            }
            _ => None,
        };
        let (cols, card) = super::home::grid_metrics(window);
        match s.page(&route) {
            Load::Ready(page) => {
                let body_items = match &albums {
                    Some(Load::Ready(list)) => list.len().div_ceil(cols),
                    Some(_) => 1,
                    None => page.tracks.len(),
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
                        _ => track_row(
                            &state,
                            &page.tracks,
                            ix - 1,
                            custom_local_pl_id.as_deref(),
                            cx,
                        )
                        .into_any_element(),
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
            .label("清空记录")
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
                .label("添加文件夹")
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
                        "扫描中…"
                    } else {
                        "重新扫描"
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
        let cur_title = page.title.clone();
        local_actions.push(
            Button::new("local-pl-rename")
                .icon(lucide("pencil"))
                .label("重命名")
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
        let del_title = page.title.clone();
        local_actions.push(
            Button::new("local-pl-delete")
                .icon(lucide("trash"))
                .label("删除歌单")
                .outline()
                .on_click(move |_, window, cx| {
                    let state = state_del.clone();
                    let id = del_id.clone();
                    let name = del_title.clone();
                    window.open_alert_dialog(cx, move |alert, _, _| {
                        let state = state.clone();
                        let id = id.clone();
                        alert
                            .title(format!("删除本地歌单「{name}」？"))
                            .description("仅删除歌单列表，不会删除磁盘上的任何音乐文件。")
                            .confirm()
                            .ok_text("删除")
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
                                .child(page.title.clone()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(page.subtitle.clone()),
                        )
                        .child(
                            h_flex()
                                .mt_6()
                                .gap_3()
                                .child(
                                    Button::new("play-all")
                                        .primary()
                                        .icon(own_icon(own::PLAY))
                                        .label("播放全部")
                                        .disabled(empty)
                                        .on_click(move |_, _, cx| {
                                            state_play
                                                .update(cx, |s, cx| s.play_list(&tracks, 0, cx))
                                        }),
                                )
                                .child(
                                    Button::new("shuffle")
                                        .icon(lucide("shuffle"))
                                        .label("随机播放")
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
                        "还没有添加本地音乐文件夹"
                    } else if local_scanning && is_local_all {
                        "正在扫描本地音乐…"
                    } else {
                        "这里还没有歌曲"
                    })
                    .when(is_local_all && !has_local_folders, |d| {
                        d.child(
                            Button::new("empty-add-folder")
                                .primary()
                                .icon(lucide("folder-plus"))
                                .label("选择音乐文件夹")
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
            (account.has_playlist(id), "已收藏", "收藏")
        }
        Route::Album(..) => (account.has_album(id), "已收藏", "收藏"),
        _ => (account.follows(id), "已关注", "关注"),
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
        .child(tab(ArtistTab::Songs, format!("热门歌曲 {songs}")))
        .child(tab(
            ArtistTab::Albums,
            match albums {
                Some(n) => format!("专辑 {n}"),
                None => "专辑".to_string(),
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
        .child(div().flex_1().child("标题"))
        .child(div().w(sz(240.)).child("专辑"))
        .child(div().w(sz(40.)).text_center().child("喜欢"))
        .child(div().w(sz(56.)).child("时长"))
}

pub(super) fn track_row(
    state: &Entity<AppState>,
    tracks: &Arc<Vec<Track>>,
    ix: usize,
    local_playlist_id: Option<&str>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let Some(track) = tracks.get(ix) else {
        return div().into_any_element();
    };
    let s = state.read(cx);
    let is_current = s.current_track().is_some_and(|t| t.key == track.key);
    let playing = is_current && s.is_playing();
    let liked = s.is_liked(track);
    let is_local = track.key.provider == ProviderId::Local;
    let local_playlists = if is_local {
        s.local_playlists.clone()
    } else {
        Vec::new()
    };
    let show_local_menu = is_local && (!local_playlists.is_empty() || local_playlist_id.is_some());
    let local_pl_id = local_playlist_id.map(str::to_string);
    let accent = theme.primary;
    let row_id = SharedString::from(format!("row-{}-{}", ix, track.id()));

    let play = {
        let state = state.clone();
        let tracks = tracks.clone();
        move |cx: &mut App| state.update(cx, |s, cx| s.play_list(&tracks, ix, cx))
    };
    let play_row = play.clone();
    let like = {
        let state = state.clone();
        let track = track.clone();
        move |cx: &mut App| state.update(cx, |s, cx| s.toggle_like(&track, cx))
    };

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
                    h_flex()
                        .w(sz(56.))
                        .items_center()
                        .justify_end()
                        .gap_1()
                        .when(show_local_menu, |h| {
                            let state = state.clone();
                            let tid = track.id().to_string();
                            let pls = local_playlists.clone();
                            let cur_pl = local_pl_id.clone();
                            h.child(
                                div()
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
                                        .icon(lucide("list-plus"))
                                        .tooltip("本地歌单操作")
                                        .dropdown_menu_with_anchor(
                                            Anchor::BottomRight,
                                            move |mut menu, _, _| {
                                                for pl in &pls {
                                                    let state = state.clone();
                                                    let pl_id = pl.id.clone();
                                                    let tid = tid.clone();
                                                    menu = menu.item(
                                                        PopupMenuItem::new(format!(
                                                            "添加到「{}」",
                                                            pl.name
                                                        ))
                                                        .on_click(move |_, _, cx| {
                                                            state.update(cx, |s, cx| {
                                                                s.add_track_to_local_playlist(
                                                                    &pl_id, &tid, cx,
                                                                )
                                                            });
                                                        }),
                                                    );
                                                }
                                                if let Some(pl_id) = cur_pl.clone() {
                                                    let state = state.clone();
                                                    let tid = tid.clone();
                                                    menu = menu.item(
                                                        PopupMenuItem::new("从当前歌单移除")
                                                            .on_click(move |_, _, cx| {
                                                                state.update(cx, |s, cx| {
                                                                    s.remove_track_from_local_playlist(
                                                                        &pl_id, &tid, cx,
                                                                    )
                                                                });
                                                            }),
                                                    );
                                                }
                                                menu
                                            },
                                        ),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(format_duration(track.duration_ms)),
                        ),
                ),
        )
        .into_any_element()
}
