//! Sidebar: category first, platform second.
//!
//! Each category (我喜欢的音乐, 每日推荐, 创建的歌单 …) lists the signed-in
//! platforms that support it, gated by `MusicProvider::capabilities()`.
//! A category with no platform is hidden; with exactly one it skips the
//! platform level and goes straight to its entry / playlists. Open state is
//! ours (persisted in settings), not gpui-kit's positional submenu state.

use gpui_kit::component::sidebar::{
    Sidebar, SidebarCollapsible, SidebarGroup, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _};
use gpui_kit::*;
use mono_core::{Capability, ProviderId};
use mono_provider_local::{LOCAL_ALL_ID, LOCAL_LIKED_ID};

use super::MonoApp;
use super::widgets::{lucide, own_icon, provider_icon, sz};
use crate::assets::own;
use crate::state::{AppState, Route};

pub fn sidebar_width() -> Pixels {
    sz(240.)
}

/// Indent of platform rows and of playlists under a platform.
const INDENT_1: f32 = 26.;
const INDENT_2: f32 = 44.;

fn nav(
    state: &Entity<AppState>,
    current: &Route,
    label: impl Into<SharedString>,
    icon: impl Into<Icon>,
    route: Route,
) -> SidebarMenuItem {
    let state = state.clone();
    SidebarMenuItem::new(label)
        .icon(icon)
        .active(current == &route)
        .on_click(move |_, _, cx| {
            let route = route.clone();
            state.update(cx, |s, cx| s.navigate(route, cx));
        })
}

/// A collapsible category / platform row with a chevron at the end.
fn toggle_row(
    state: &Entity<AppState>,
    key: String,
    open: bool,
    label: impl Into<SharedString>,
    icon: impl Into<Icon>,
    contains_current: bool,
    muted: Hsla,
) -> SidebarMenuItem {
    let state = state.clone();
    SidebarMenuItem::new(label)
        .icon(icon)
        // Collapsed over the current page: keep the trail visible.
        .active(!open && contains_current)
        .suffix(move |_, _| {
            Icon::new(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .xsmall()
            .text_color(muted)
        })
        .on_click(move |_, _, cx| {
            let key = key.clone();
            state.update(cx, |s, cx| s.toggle_sidebar_node(&key, cx));
        })
}

/// One platform's entry in a leaf category (e.g. 每日推荐 → 网易云音乐).
struct Leaf {
    provider: ProviderId,
    route: Route,
}

/// One platform's playlists in a playlist category.
struct PlaylistSet {
    provider: ProviderId,
    items: Vec<(SharedString, Route)>,
    /// "新建本地歌单" row (local playlists only).
    create_local: bool,
}

impl MonoApp {
    pub(super) fn render_sidebar(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = &self.state;
        let s = state.read(cx);
        let route = s.route.clone();
        let muted = cx.theme().muted_foreground;
        let primary = s.primary();

        // Platforms with data in the sidebar: signed-in online accounts
        // (primary first) and the local library.
        let mut platforms: Vec<_> = s.signed_in();
        platforms.sort_by_key(|(pid, _)| *pid != primary);
        if let Some(local) = s.account(ProviderId::Local) {
            platforms.push((ProviderId::Local, local));
        }
        let has_local_music = s.local_track_count > 0;

        // ---- leaf categories
        let leaves =
            |cap: Capability,
             pick: &dyn Fn(ProviderId, &crate::state::Account) -> Option<Route>| {
                platforms
                    .iter()
                    .filter(|(pid, _)| s.provider_caps(*pid).has(cap))
                    .filter_map(|(pid, a)| {
                        pick(*pid, a).map(|route| Leaf {
                            provider: *pid,
                            route,
                        })
                    })
                    .collect::<Vec<_>>()
            };
        let liked = leaves(Capability::LikedTracks, &|pid, a| {
            if pid == ProviderId::Local {
                (!a.liked.is_empty()).then(|| Route::Playlist(pid, LOCAL_LIKED_ID.into()))
            } else {
                a.liked_playlist()
                    .map(|p| Route::Playlist(pid, p.id.clone()))
            }
        });
        let daily = leaves(Capability::Daily, &|pid, _| Some(Route::Daily(pid)));
        let albums = leaves(Capability::SavedAlbums, &|pid, a| {
            (!a.saved_albums.is_empty()).then_some(Route::SavedAlbums(pid))
        });
        let artists = leaves(Capability::FollowedArtists, &|pid, a| {
            (!a.followed_artists.is_empty()).then_some(Route::FollowedArtists(pid))
        });

        // ---- playlist categories
        let mut created = Vec::new();
        let mut subscribed = Vec::new();
        for (pid, account) in &platforms {
            if !s.provider_caps(*pid).has(Capability::UserPlaylists) {
                continue;
            }
            let pid = *pid;
            if pid == ProviderId::Local {
                if has_local_music || !s.local_playlists.is_empty() {
                    created.push(PlaylistSet {
                        provider: pid,
                        items: s
                            .local_playlists
                            .iter()
                            .map(|p| (p.name.clone().into(), Route::Playlist(pid, p.id.clone())))
                            .collect(),
                        create_local: true,
                    });
                }
                continue;
            }
            let (mine, theirs) = account.split_playlists();
            let items = |list: Vec<&mono_core::PlaylistSummary>| {
                list.into_iter()
                    .map(|p| (p.name.clone().into(), Route::Playlist(pid, p.id.clone())))
                    .collect::<Vec<_>>()
            };
            if !mine.is_empty() {
                created.push(PlaylistSet {
                    provider: pid,
                    items: items(mine),
                    create_local: false,
                });
            }
            if !theirs.is_empty() {
                subscribed.push(PlaylistSet {
                    provider: pid,
                    items: items(theirs),
                    create_local: false,
                });
            }
        }

        // ---- build menus
        let leaf_category = |menu: SidebarMenu,
                             key: &str,
                             label: &str,
                             icon: Icon,
                             entries: &[Leaf]|
         -> SidebarMenu {
            match entries {
                [] => menu,
                // One platform: the category itself is the entry.
                [only] => menu.child(nav(
                    state,
                    &route,
                    label.to_string(),
                    icon,
                    only.route.clone(),
                )),
                many => {
                    let open = s.sidebar_node_open(key, true);
                    let current = many.iter().any(|l| l.route == route);
                    let mut menu = menu.child(toggle_row(
                        state,
                        key.into(),
                        open,
                        label.to_string(),
                        icon,
                        current,
                        muted,
                    ));
                    if open {
                        for l in many {
                            menu = menu.child(
                                nav(
                                    state,
                                    &route,
                                    l.provider.name(),
                                    provider_icon(l.provider).text_color(rgb(l.provider.color())),
                                    l.route.clone(),
                                )
                                .pl(sz(INDENT_1)),
                            );
                        }
                    }
                    menu
                }
            }
        };

        let mine = SidebarMenu::new();
        let mine = leaf_category(
            mine,
            "my:liked",
            "我喜欢的音乐",
            own_icon(own::HEART_FILL),
            &liked,
        );
        let mine = leaf_category(
            mine,
            "my:daily",
            "每日推荐",
            Icon::new(IconName::Calendar),
            &daily,
        );
        let mine = mine.child(nav(
            state,
            &route,
            "最近播放",
            lucide("clock"),
            Route::Recent,
        ));
        let mine = leaf_category(mine, "my:albums", "收藏的专辑", lucide("disc-3"), &albums);
        let mine = leaf_category(
            mine,
            "my:artists",
            "关注的歌手",
            lucide("mic-vocal"),
            &artists,
        );
        let local_label = if has_local_music {
            format!("本地文件 {}", s.local_track_count)
        } else {
            "本地文件".to_string()
        };
        let mine = mine.child(nav(
            state,
            &route,
            local_label,
            lucide("hard-drive"),
            Route::Playlist(ProviderId::Local, LOCAL_ALL_ID.into()),
        ));

        let create_row = |indent: f32| {
            SidebarMenuItem::new("新建本地歌单")
                .icon(Icon::new(IconName::Plus))
                .pl(sz(indent))
                .on_click(
                    cx.listener(|this, _, window, cx| this.open_create_local_playlist(window, cx)),
                )
        };
        let playlist_category =
            |menu: SidebarMenu, key: &str, label: &str, sets: &[PlaylistSet]| -> SidebarMenu {
                if sets.is_empty() {
                    return menu;
                }
                let total: usize = sets.iter().map(|p| p.items.len()).sum();
                let open = s.sidebar_node_open(key, true);
                let current = sets
                    .iter()
                    .any(|p| p.items.iter().any(|(_, r)| *r == route));
                let mut menu = menu.child(toggle_row(
                    state,
                    key.into(),
                    open,
                    format!("{label} {total}"),
                    lucide("list-music"),
                    current,
                    muted,
                ));
                if !open {
                    return menu;
                }
                let rows = |menu: SidebarMenu, set: &PlaylistSet, indent: f32| {
                    let mut menu = menu;
                    if set.create_local {
                        menu = menu.child(create_row(indent));
                    }
                    for (name, r) in &set.items {
                        menu = menu.child(
                            nav(state, &route, name.clone(), lucide("list-music"), r.clone())
                                .pl(sz(indent)),
                        );
                    }
                    menu
                };
                match sets {
                    // One platform: playlists straight under the category.
                    [only] => rows(menu, only, INDENT_1),
                    many => {
                        for set in many {
                            let pkey = format!("{key}:{}", set.provider.key());
                            // Only the primary platform starts expanded.
                            let open = s.sidebar_node_open(&pkey, set.provider == primary);
                            let current = set.items.iter().any(|(_, r)| *r == route);
                            menu = menu.child(
                                toggle_row(
                                    state,
                                    pkey,
                                    open,
                                    format!("{} {}", set.provider.name(), set.items.len()),
                                    provider_icon(set.provider)
                                        .text_color(rgb(set.provider.color())),
                                    current,
                                    muted,
                                )
                                .pl(sz(INDENT_1)),
                            );
                            if open {
                                menu = rows(menu, set, INDENT_2);
                            }
                        }
                        menu
                    }
                }
            };
        let lists = SidebarMenu::new();
        let lists = playlist_category(lists, "pl:created", "创建的歌单", &created);
        let lists = playlist_category(lists, "pl:subscribed", "收藏的歌单", &subscribed);

        let mut sidebar = Sidebar::new("sidebar")
            .collapsible(SidebarCollapsible::None)
            .w(sidebar_width())
            .border_r_0()
            .bg(cx.theme().sidebar)
            .child(
                SidebarGroup::new("发现").child(SidebarMenu::new().child(nav(
                    state,
                    &route,
                    "精选",
                    lucide("sparkles"),
                    Route::Home,
                ))),
            )
            .child(SidebarGroup::new("我的音乐").child(mine));
        if !created.is_empty() || !subscribed.is_empty() {
            sidebar = sidebar.child(SidebarGroup::new("歌单").child(lists));
        }
        sidebar
    }
}
