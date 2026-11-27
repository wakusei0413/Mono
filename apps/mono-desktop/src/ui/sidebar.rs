use gpui_kit::component::sidebar::{
    Sidebar, SidebarCollapsible, SidebarFooter, SidebarGroup, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{PlaylistSummary, ProviderId};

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

        // One group per signed-in platform, so more sources slot in naturally.
        let accounts = s.signed_in();
        let multi = accounts.len() > 1;
        for (pid, account) in accounts {
            let mut mine = SidebarMenu::new().child(nav(
                state,
                &route,
                "每日推荐",
                Icon::new(IconName::Calendar),
                Route::Daily(pid),
            ));
            if let Some(liked) = account.liked_playlist() {
                mine = mine.child(nav(
                    state,
                    &route,
                    "我喜欢的音乐",
                    own_icon(own::HEART_FILL),
                    Route::Playlist(pid, liked.id.clone()),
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

        let active = route == Route::Settings;
        let theme = cx.theme();
        let state = state.clone();
        sidebar.footer(
            SidebarFooter::new().child(
                h_flex()
                    .id("nav-settings")
                    .w_full()
                    .px_2()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .text_sm()
                    .when(active, |d| {
                        d.bg(theme.sidebar_accent)
                            .text_color(theme.sidebar_accent_foreground)
                    })
                    .hover(|d| d.bg(theme.sidebar_accent))
                    .child(Icon::new(IconName::Settings))
                    .child("设置与音源")
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.navigate(Route::Settings, cx))
                    }),
            ),
        )
    }
}
