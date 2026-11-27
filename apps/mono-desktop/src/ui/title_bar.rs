use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Selectable as _, Sizable as _, TitleBar, WindowExt as _,
};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::Quality;

use super::MonoApp;
use super::widgets::own_icon;
use crate::assets::own;
use crate::ui::sidebar::SIDEBAR_WIDTH;

impl MonoApp {
    pub(super) fn render_title_bar(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let user = s.user.clone();
        let can_back = s.can_go_back();
        let theme = cx.theme();

        TitleBar::new()
            .h(px(56.))
            .bg(theme.sidebar)
            .border_b_0()
            .child(
                h_flex()
                    .w(SIDEBAR_WIDTH - px(12.))
                    .flex_none()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .size_8()
                            .rounded(px(9.))
                            .bg(theme.primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.primary_foreground)
                            .child(own_icon(own::LOGO).size_5()),
                    )
                    .child(div().text_lg().font_weight(FontWeight::BOLD).child("Mono")),
            )
            .child(
                h_flex()
                    .flex_1()
                    .gap_3()
                    .items_center()
                    .child(
                        Button::new("back")
                            .icon(IconName::ChevronLeft)
                            .outline()
                            .small()
                            .disabled(!can_back)
                            .tooltip("后退 (Alt+←)")
                            .on_click({
                                let state = state.clone();
                                move |_, _, cx| state.update(cx, |s, cx| s.go_back(cx))
                            }),
                    )
                    .child(
                        div().w(px(300.)).child(
                            Input::new(&self.search)
                                .small()
                                .cleanable(true)
                                .prefix(Icon::new(IconName::Search).small()),
                        ),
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
                            this.child(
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
                                            .when_some(avatar, |a, url| {
                                                a.src(super::widgets::thumb(&url, 28.))
                                            }),
                                    )
                                    .child(div().text_sm().child(name.clone()))
                                    .on_click(move |_, window, cx| {
                                        let state = state.clone();
                                        window.open_alert_dialog(cx, move |alert, _, _| {
                                            let state = state.clone();
                                            alert
                                                .title("退出登录？")
                                                .description("将清除本机保存的网易云登录状态。")
                                                .confirm()
                                                .ok_text("退出登录")
                                                .ok_variant(ButtonVariant::Danger)
                                                .on_ok(move |_, _, cx| {
                                                    state.update(cx, |s, cx| s.logout(cx));
                                                    true
                                                })
                                        });
                                    }),
                            )
                        }
                        None => this.child(
                            Button::new("login")
                                .icon(IconName::CircleUser)
                                .label("登录网易云")
                                .ghost()
                                .small()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_login(window, cx);
                                })),
                        ),
                    })
                    .child(
                        Button::new("settings")
                            .icon(IconName::Settings)
                            .ghost()
                            .small()
                            .tooltip("设置")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_settings(window, cx);
                            })),
                    ),
            )
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let current = state.read(cx).settings.quality;
            let state = state.clone();
            dialog.title("设置").w(px(420.)).child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("播放音质"),
                    )
                    .child(h_flex().gap_2().children(Quality::ALL.iter().map(|&q| {
                        let state = state.clone();
                        Button::new(SharedString::from(format!("q-{}", q.label())))
                            .label(q.label())
                            .small()
                            .selected(q == current)
                            .when(q == current, |b| b.primary())
                            .on_click(move |_, window, cx| {
                                state.update(cx, |s, cx| s.set_quality(q, cx));
                                window.close_dialog(cx);
                            })
                    })))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                "无损 / Hi-Res 需要网易云会员；外观可在 theme.toml 中实时调整。",
                            ),
                    ),
            )
        });
    }
}
