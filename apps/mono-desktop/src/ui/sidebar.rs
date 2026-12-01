//! Sidebar.
//!
//! One entry per category, never per platform. 我喜欢的音乐 and 每日推荐 open
//! one platform's page (the last one shown), which switches platforms with
//! pills in its header (`AppState::feed_routes`); they are hidden when no
//! platform supports them. 歌单 / 专辑 / 歌手 are single merged pages across
//! every platform, with a source filter on the page itself.

use gpui_kit::component::sidebar::{
    Sidebar, SidebarCollapsible, SidebarGroup, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::{ActiveTheme, Icon, IconName};
use gpui_kit::*;
use mono_core::ProviderId;
use mono_provider_local::LOCAL_ALL_ID;
use rust_i18n::t;

use super::MonoApp;
use super::widgets::{lucide, own_icon, sz};
use crate::assets::own;
use crate::state::{AppState, Feed, Route};

pub fn sidebar_width() -> Pixels {
    sz(240.)
}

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

impl MonoApp {
    pub(super) fn render_sidebar(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = &self.state;
        let s = state.read(cx);
        let route = s.route.clone();
        let has_local_music = s.local_track_count > 0;
        let online_signed_in = !s.signed_in().is_empty();

        // 我喜欢的音乐 / 每日推荐: one entry, active on any platform's page.
        let feed = |menu: SidebarMenu, f: Feed, label: SharedString, icon: Icon| -> SidebarMenu {
            let Some(entry) = s.feed_entry(f) else {
                return menu;
            };
            let active = s.feed_of(&route) == Some(f);
            let state = state.clone();
            menu.child(
                SidebarMenuItem::new(label)
                    .icon(icon)
                    .active(active)
                    .on_click(move |_, _, cx| {
                        let entry = entry.clone();
                        state.update(cx, |s, cx| {
                            // Already on this entry: stay on the platform shown.
                            if s.feed_of(&s.route) != Some(f) {
                                s.navigate(entry, cx);
                            }
                        });
                    }),
            )
        };

        // Merged library pages: shown when any platform has something there
        // (or the user can create a playlist on a signed-in platform).
        let has_playlists = online_signed_in
            || has_local_music
            || !s
                .library_playlists(crate::state::PlaylistTab::Created)
                .is_empty();
        let has_albums = !s.library_albums().is_empty();
        let has_artists = !s.library_artists().is_empty();

        // 发现: what the platforms recommend; 我的音乐: the user's own library.
        let discover = SidebarMenu::new().child(nav(
            state,
            &route,
            t!("sidebar.featured"),
            lucide("sparkles"),
            Route::Home,
        ));
        let discover = feed(
            discover,
            Feed::Daily,
            t!("sidebar.daily").into(),
            Icon::new(IconName::Calendar),
        );
        let discover = feed(
            discover,
            Feed::Radio,
            t!("sidebar.radio").into(),
            lucide("radio"),
        );
        let discover = discover.child(nav(
            state,
            &route,
            t!("sidebar.charts"),
            lucide("flame"),
            Route::Charts,
        ));

        let mine = feed(
            SidebarMenu::new(),
            Feed::Liked,
            t!("sidebar.liked").into(),
            own_icon(own::HEART_FILL),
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
            .child(SidebarGroup::new(t!("sidebar.discover")).child(discover))
            .child(SidebarGroup::new(t!("sidebar.my_music")).child(mine))
    }
}
