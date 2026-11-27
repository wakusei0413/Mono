use super::widgets::lucide;
use gpui_kit::component::sidebar::{Sidebar, SidebarGroup, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{ActiveTheme, Icon, IconName};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::*;
use mono_core::PlaylistSummary;

use super::MonoApp;
use super::widgets::own_icon;
use crate::assets::own;
use crate::state::{AppState, Route};

pub const SIDEBAR_WIDTH: Pixels = px(232.);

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
    list: &[&PlaylistSummary],
) -> Vec<SidebarMenuItem> {
    list.iter()
        .map(|p| {
            nav(
                state,
                current,
                p.name.clone(),
                lucide("list-music"),
                Route::Playlist(p.id.clone()),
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
        let logged_in = s.is_logged_in();
        let liked = s.liked_playlist().map(|p| p.id.clone());
        let (created, subscribed) = s.split_playlists();
        let created = playlist_items(state, &route, &created);
        let subscribed = playlist_items(state, &route, &subscribed);

        let mut discover =
            SidebarMenu::new().child(nav(state, &route, "精选", lucide("sparkles"), Route::Home));
        if logged_in {
            discover = discover.child(nav(
                state,
                &route,
                "每日推荐",
                Icon::new(IconName::Calendar),
                Route::Daily,
            ));
        }

        let mut sidebar = Sidebar::new("sidebar")
            .collapsible(gpui_kit::component::sidebar::SidebarCollapsible::None)
            .w(SIDEBAR_WIDTH)
            .border_r_0()
            .bg(cx.theme().sidebar)
            .child(SidebarGroup::new("发现").child(discover));

        if let Some(liked) = liked {
            sidebar = sidebar.child(
                SidebarGroup::new("我的音乐").child(SidebarMenu::new().child(nav(
                    state,
                    &route,
                    "我喜欢的音乐",
                    own_icon(own::HEART_FILL),
                    Route::Playlist(liked),
                ))),
            );
        }
        if !created.is_empty() {
            sidebar = sidebar.child(
                SidebarGroup::new(format!("创建的歌单 {}", created.len()))
                    .child(SidebarMenu::new().children(created)),
            );
        }
        if !subscribed.is_empty() {
            sidebar = sidebar.child(
                SidebarGroup::new(format!("收藏的歌单 {}", subscribed.len()))
                    .child(SidebarMenu::new().children(subscribed)),
            );
        }
        sidebar
    }
}
