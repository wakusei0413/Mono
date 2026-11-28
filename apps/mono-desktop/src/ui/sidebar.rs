use gpui_kit::component::sidebar::{
    Sidebar, SidebarCollapsible, SidebarGroup, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::{ActiveTheme, Icon, IconName};
use gpui_kit::*;
use mono_core::{PlaylistSummary, ProviderId};
use mono_provider_local::{LOCAL_ALL_ID, LOCAL_LIKED_ID};

use super::MonoApp;
use super::widgets::{lucide, own_icon, sz};
use crate::assets::own;
use crate::state::{AppState, Route};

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

fn playlist_items(
    state: &Entity<AppState>,
    current: &Route,
    provider: ProviderId,
    list: &[&PlaylistSummary],
) -> Vec<SidebarMenuItem> {
    list.iter()
        .map(|p| {
            nav(
                state,
                current,
                p.name.clone(),
                lucide("list-music"),
                Route::Playlist(provider, p.id.clone()),
            )
        })
        .collect()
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
            );

        // One group per signed-in online platform, so more sources slot in naturally.
        let accounts = s.signed_in();
        let multi = accounts.len() > 1;
        let recent = || nav(state, &route, "最近播放", lucide("clock"), Route::Recent);
        if accounts.is_empty() {
            sidebar = sidebar
                .child(SidebarGroup::new("我的音乐").child(SidebarMenu::new().child(recent())));
        }
        for (i, (pid, account)) in accounts.into_iter().enumerate() {
            let caps = s.provider_caps(pid);
            let mut mine = SidebarMenu::new();
            if caps.has(mono_core::Capability::Daily) {
                mine = mine.child(nav(
                    state,
                    &route,
                    "每日推荐",
                    Icon::new(IconName::Calendar),
                    Route::Daily(pid),
                ));
            }
            if let Some(liked) = account.liked_playlist() {
                mine = mine.child(nav(
                    state,
                    &route,
                    "我喜欢的音乐",
                    own_icon(own::HEART_FILL),
                    Route::Playlist(pid, liked.id.clone()),
                ));
            }
            if i == 0 {
                mine = mine.child(recent());
            }
            if !account.saved_albums.is_empty() {
                mine = mine.child(nav(
                    state,
                    &route,
                    "收藏的专辑",
                    lucide("disc-3"),
                    Route::SavedAlbums(pid),
                ));
            }
            if !account.followed_artists.is_empty() {
                mine = mine.child(nav(
                    state,
                    &route,
                    "关注的歌手",
                    lucide("mic-vocal"),
                    Route::FollowedArtists(pid),
                ));
            }
            let title = if multi {
                format!("我的音乐 · {}", pid.name())
            } else {
                "我的音乐".to_string()
            };
            sidebar = sidebar.child(SidebarGroup::new(title).child(mine));

            let (created, subscribed) = account.split_playlists();
            if !created.is_empty() {
                sidebar = sidebar.child(
                    SidebarGroup::new(format!("创建的歌单 {}", created.len())).child(
                        SidebarMenu::new().children(playlist_items(state, &route, pid, &created)),
                    ),
                );
            }
            if !subscribed.is_empty() {
                sidebar = sidebar.child(
                    SidebarGroup::new(format!("收藏的歌单 {}", subscribed.len())).child(
                        SidebarMenu::new().children(playlist_items(
                            state,
                            &route,
                            pid,
                            &subscribed,
                        )),
                    ),
                );
            }
        }

        // ---- Dedicated Local Music library section
        let local_count = s.local_track_count;
        let local_account = s.account(ProviderId::Local);
        let local_playlists = s.local_playlists.clone();
        let all_label = if local_count > 0 {
            format!("全部歌曲 ({local_count})")
        } else {
            "全部歌曲".to_string()
        };
        let mut local_menu = SidebarMenu::new()
            .child(nav(
                state,
                &route,
                all_label,
                lucide("hard-drive"),
                Route::Playlist(ProviderId::Local, LOCAL_ALL_ID.into()),
            ))
            .child(nav(
                state,
                &route,
                "我喜欢的本地音乐",
                own_icon(own::HEART_FILL),
                Route::Playlist(ProviderId::Local, LOCAL_LIKED_ID.into()),
            ));
        if local_account.is_some_and(|a| !a.saved_albums.is_empty()) {
            local_menu = local_menu.child(nav(
                state,
                &route,
                "本地专辑",
                lucide("disc-3"),
                Route::SavedAlbums(ProviderId::Local),
            ));
        }
        if local_account.is_some_and(|a| !a.followed_artists.is_empty()) {
            local_menu = local_menu.child(nav(
                state,
                &route,
                "本地歌手",
                lucide("mic-vocal"),
                Route::FollowedArtists(ProviderId::Local),
            ));
        }
        sidebar = sidebar.child(SidebarGroup::new("本地音乐").child(local_menu));

        let mut local_pl_menu = SidebarMenu::new().child(
            SidebarMenuItem::new("新建本地歌单")
                .icon(Icon::new(IconName::Plus))
                .on_click(
                    cx.listener(|this, _, window, cx| this.open_create_local_playlist(window, cx)),
                ),
        );
        for pl in &local_playlists {
            local_pl_menu = local_pl_menu.child(nav(
                state,
                &route,
                pl.name.clone(),
                lucide("list-music"),
                Route::Playlist(ProviderId::Local, pl.id.clone()),
            ));
        }
        let pl_title = if local_playlists.is_empty() {
            "本地歌单".to_string()
        } else {
            format!("本地歌单 {}", local_playlists.len())
        };
        sidebar = sidebar.child(SidebarGroup::new(pl_title).child(local_pl_menu));

        sidebar
    }
}
