//! Sidebar.
//!
//! One entry per category, never per platform. 我喜欢的音乐 and 每日推荐 open
//! one platform's page (the last one shown), which switches platforms with
//! pills in its header (`AppState::feed_routes`); they are hidden when no
//! platform supports them. 歌单 / 专辑 / 歌手 are single merged pages across
//! every platform, with a source filter on the page itself.

use std::rc::Rc;

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::component::sidebar::{Sidebar, SidebarCollapsible, SidebarGroup, SidebarItem};
use gpui_kit::component::{
    ActiveTheme, Collapsible, Icon, IconName, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::ProviderId;
use mono_provider_local::LOCAL_ALL_ID;
use rust_i18n::t;

use super::MonoApp;
use super::motion::SPRING_SILK;
use super::widgets::{blend, lucide, own_icon, sz};
use crate::assets::own;
use crate::state::{AppState, Feed, Route};

pub fn sidebar_width() -> Pixels {
    sz(240.)
}

#[derive(Clone, Default)]
struct NavigationMenu {
    rows: Vec<NavigationItem>,
    collapsed: bool,
}

impl NavigationMenu {
    fn child(mut self, row: NavigationItem) -> Self {
        self.rows.push(row);
        self
    }
}

impl Collapsible for NavigationMenu {
    fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        self
    }
}

impl SidebarItem for NavigationMenu {
    fn render(self, id: impl Into<ElementId>, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = id.into();
        v_flex()
            .gap_2()
            .children(self.rows.into_iter().enumerate().map(|(index, row)| {
                row.render(
                    SharedString::from(format!("{id}-{index}")),
                    self.collapsed,
                    cx,
                )
            }))
    }
}

type SidebarClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(Clone)]
struct NavigationItem {
    label: SharedString,
    icon: Icon,
    active: bool,
    on_click: SidebarClick,
}

impl NavigationItem {
    fn render(self, id: SharedString, collapsed: bool, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let accent = Hsla::from(theme.tokens.sidebar_accent);
        let accent_foreground = theme.sidebar_accent_foreground;
        let foreground = theme.sidebar_foreground;
        let active = self.active;
        let row = h_flex()
            .flex_row_dir(cx)
            .size_full()
            .id("item")
            .role(Role::TreeItem)
            .aria_label(self.label.clone())
            .aria_selected(active)
            .overflow_x_hidden()
            .flex_shrink_0()
            .p_2()
            .gap_x_2()
            .rounded(theme.radius)
            .text_sm()
            .when(!active, |row| {
                row.hover(|row| {
                    row.bg(theme.sidebar_accent.opacity(0.8))
                        .text_color(accent_foreground)
                })
            })
            .child(self.icon)
            .when(collapsed, |row| row.justify_center())
            .when(!collapsed, |row| {
                row.h_7().child(
                    h_flex()
                        .flex_row_dir(cx)
                        .flex_1()
                        .gap_x_2()
                        .justify_between()
                        .overflow_x_hidden()
                        .child(
                            h_flex()
                                .flex_row_dir(cx)
                                .flex_1()
                                .overflow_x_hidden()
                                .child(self.label),
                        ),
                )
            })
            .on_click(move |event, window, cx| (self.on_click)(event, window, cx));
        div().id(id).test_support().w_full().child(row.with_spring(
            "selected-color",
            SpringAnimation::new(SPRING_SILK).to(f32::from(active)),
            move |row, t| {
                let t = t.clamp(0., 1.);
                row.bg(accent.opacity(t))
                    .text_color(blend(foreground, accent_foreground, t))
                    .when(t >= 0.5, |row| row.font_medium())
            },
        ))
    }
}

fn nav(
    state: &Entity<AppState>,
    current: &Route,
    label: impl Into<SharedString>,
    icon: impl Into<Icon>,
    route: Route,
) -> NavigationItem {
    let state = state.clone();
    NavigationItem {
        label: label.into(),
        icon: icon.into(),
        active: current == &route,
        on_click: Rc::new(move |_, _, cx| state.update(cx, |s, cx| s.navigate(route.clone(), cx))),
    }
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
        let feed =
            |menu: NavigationMenu, f: Feed, label: SharedString, icon: Icon| -> NavigationMenu {
                let Some(entry) = s.feed_entry(f) else {
                    return menu;
                };
                let active = s.feed_of(&route) == Some(f);
                let state = state.clone();
                menu.child(NavigationItem {
                    label,
                    icon,
                    active,
                    on_click: Rc::new(move |_, _, cx| {
                        state.update(cx, |s, cx| {
                            // Already on this entry: stay on the platform shown.
                            if s.feed_of(&s.route) != Some(f) {
                                s.navigate(entry.clone(), cx);
                            }
                        });
                    }),
                })
            };

        // Merged library pages: shown when any platform has something there
        // (or the user can create a playlist on a signed-in platform).
        let has_playlists = online_signed_in
            || has_local_music
            || s.library_playlists(crate::state::PlaylistTab::Created).1 > 0;
        let has_albums = s.library_albums().next().is_some();
        let has_artists = s.library_artists().next().is_some();

        // 发现: what the platforms recommend; 我的音乐: the user's own library.
        let discover = NavigationMenu::default().child(nav(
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
            NavigationMenu::default(),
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
            Route::Playlist(ProviderId::LOCAL, LOCAL_ALL_ID.into()),
        ));

        Sidebar::new("sidebar")
            .collapsible(SidebarCollapsible::None)
            .w(sidebar_width())
            .border_r_0()
            .bg(self.surface(cx.theme().sidebar))
            .child(SidebarGroup::new(t!("sidebar.discover")).child(discover))
            .child(SidebarGroup::new(t!("sidebar.my_music")).child(mine))
    }
}
