use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, TitleBar, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::MonoApp;
use super::widgets::{own_icon, sz, thumb};
use crate::assets::own;
use crate::state::Route;
use crate::ui::sidebar::sidebar_width;

pub fn title_bar_height() -> Pixels {
    sz(60.)
}

/// The whole title bar is a window-drag area. On Windows the drag area wins
/// the hit test even over child elements, so a press on a control would start
/// a window move and its click would be lost. `occlude()` stops the hit test at
/// the control, so it gets normal client clicks.
fn control(child: impl IntoElement) -> Div {
    div().occlude().child(child)
}

impl MonoApp {
    pub(super) fn render_title_bar(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let primary = s.primary();
        let user = s.primary_user().cloned();
        let restoring = s.account(primary).is_some_and(|a| a.restoring);
        let can_back = s.can_go_back();
        let in_settings = s.route == Route::Settings;
        let theme = cx.theme();

        TitleBar::new()
            .h(title_bar_height())
            .bg(theme.sidebar)
            .border_b_0()
            .child(
                h_flex()
                    .w(sidebar_width() - sz(12.))
                    .flex_none()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .size(sz(34.))
                            .rounded(sz(10.))
                            .bg(theme.primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.primary_foreground)
                            .child(own_icon(own::LOGO).size(sz(22.))),
                    )
                    .child(div().text_xl().font_weight(FontWeight::BOLD).child("Mono")),
            )
            .child(
                h_flex()
                    .flex_1()
                    .gap_3()
                    .items_center()
                    .child(control(
                        Button::new("back")
                            .icon(IconName::ChevronLeft)
                            .outline()
                            .disabled(!can_back)
                            .tooltip("后退 (Alt+←)")
                            .on_click({
                                let state = state.clone();
                                move |_, _, cx| state.update(cx, |s, cx| s.go_back(cx))
                            }),
                    ))
                    .child(
                        control(
                            Input::new(&self.search)
                                .cleanable(true)
                                .prefix(Icon::new(IconName::Search)),
                        )
                        .w(sz(340.)),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .pr_2()
                    .map(|this| match &user {
                        Some(u) => {
                            let name = u.nickname.clone();
                            let avatar = u.avatar_url.clone();
                            let state = state.clone();
                            this.child(control(
                                h_flex()
                                    .id("user")
                                    .gap_2()
                                    .px_2()
                                    .py_1()
                                    .rounded(theme.radius)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.secondary_hover))
                                    .items_center()
                                    .child(
                                        Avatar::new()
                                            .small()
                                            .name(name.clone())
                                            .when_some(avatar, |a, url| a.src(thumb(&url, 32.))),
                                    )
                                    .child(div().text_sm().child(name))
                                    .on_click(move |_, _, cx| {
                                        state.update(cx, |s, cx| s.navigate(Route::Settings, cx))
                                    }),
                            ))
                        }
                        None => this.child(control(
                            Button::new("login")
                                .icon(IconName::CircleUser)
                                .label(if restoring {
                                    "正在恢复登录…".to_string()
                                } else {
                                    format!("登录{}", primary.name())
                                })
                                .ghost()
                                .loading(restoring)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_login(primary, window, cx);
                                })),
                        )),
                    })
                    .child(control(
                        Button::new("settings")
                            .icon(IconName::Settings)
                            .ghost()
                            .selected(in_settings)
                            .tooltip("设置与音源")
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| s.navigate(Route::Settings, cx))
                            }),
                    )),
            )
    }
}
