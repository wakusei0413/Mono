//! Sidebar.
//!
//! Only 我喜欢的音乐 and 每日推荐 are per platform (category first, platform
//! second, gated by `MusicProvider::capabilities()`): a category with no
//! platform is hidden, and with exactly one it skips the platform level.
//! 歌单 / 专辑 / 歌手 are single merged pages across every platform, with a
//! source filter on the page itself. Open state is ours (persisted in
//! settings), not gpui-kit's positional submenu state.

use gpui_kit::component::sidebar::{
    Sidebar, SidebarCollapsible, SidebarGroup, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _};
use gpui_kit::*;
use mono_core::{Capability, ProviderId};
use mono_provider_local::{LOCAL_ALL_ID, LOCAL_LIKED_ID};
use rust_i18n::t;

use super::MonoApp;
use super::widgets::{lucide, own_icon, provider_icon, sz};
use crate::assets::own;
use crate::state::{AppState, Route};

pub fn sidebar_width() -> Pixels {
    sz(240.)
}

/// Indent of platform rows nested under a category.
const INDENT_1: f32 = 26.;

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

/// A collapsible category row with a chevron at the end.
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

/// One platform's entry in a category (e.g. 收藏的歌单 → 网易云音乐).
struct Leaf {
    provider: ProviderId,
    route: Route,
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

        // Merged library pages: shown when any platform has something there
        // (or the user can create a playlist on a signed-in platform).
        let online_signed_in = platforms.iter().any(|(pid, _)| *pid != ProviderId::Local);
        let has_playlists = online_signed_in
            || has_local_music
            || !s
                .library_playlists(crate::state::PlaylistTab::Created)
                .is_empty();
        let has_albums = !s.library_albums().is_empty();
        let has_artists = !s.library_artists().is_empty();

        // ---- build menus
        let leaf_category = |menu: SidebarMenu,
                             key: &str,
                             label: SharedString,
                             icon: Icon,
                             entries: &[Leaf]|
         -> SidebarMenu {
            match entries {
                [] => menu,
                // One platform: the category itself is the entry.
                [only] => menu.child(nav(state, &route, label.clone(), icon, only.route.clone())),
                many => {
                    let open = s.sidebar_node_open(key, true);
                    let current = many.iter().any(|l| l.route == route);
                    let mut menu = menu.child(toggle_row(
                        state,
                        key.into(),
                        open,
                        label.clone(),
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
            t!("sidebar.liked").into(),
            own_icon(own::HEART_FILL),
            &liked,
        );
        let mine = leaf_category(
            mine,
            "my:daily",
            t!("sidebar.daily").into(),
            Icon::new(IconName::Calendar),
            &daily,
        );
        let mine = mine.child(nav(
            state,
            &route,
            t!("sidebar.recent"),
            lucide("clock"),
            Route::Recent,
        ));
        let mine = if has_playlists {
            mine.child(nav(
                state,
                &route,
                t!("sidebar.playlists"),
                lucide("list-music"),
                Route::Playlists,
            ))
        } else {
            mine
        };
        let mine = if has_albums {
            mine.child(nav(
                state,
                &route,
                t!("sidebar.albums"),
                lucide("disc-3"),
                Route::SavedAlbums,
            ))
        } else {
            mine
        };
        let mine = if has_artists {
            mine.child(nav(
                state,
                &route,
                t!("sidebar.artists"),
                lucide("mic-vocal"),
                Route::FollowedArtists,
            ))
        } else {
            mine
        };

        let local_label = if has_local_music {
            t!("sidebar.local_files_count", count = s.local_track_count).into_owned()
        } else {
            t!("sidebar.local_files").into_owned()
        };
        let mine = mine.child(nav(
            state,
            &route,
            local_label,
            lucide("hard-drive"),
            Route::Playlist(ProviderId::Local, LOCAL_ALL_ID.into()),
        ));

        Sidebar::new("sidebar")
            .collapsible(SidebarCollapsible::None)
            .w(sidebar_width())
            .border_r_0()
            .bg(cx.theme().sidebar)
            .child(
                SidebarGroup::new(t!("sidebar.discover")).child(SidebarMenu::new().child(nav(
                    state,
                    &route,
                    t!("sidebar.featured"),
                    lucide("sparkles"),
                    Route::Home,
                ))),
            )
            .child(SidebarGroup::new(t!("sidebar.my_music")).child(mine))
    }
}
