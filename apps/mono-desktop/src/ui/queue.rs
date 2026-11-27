use super::widgets::lucide;
#[allow(unused_imports)]
use super::widgets::sz;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::format_duration;

use super::MonoApp;
use super::player_bar::player_bar_height;

impl MonoApp {
    pub(super) fn render_queue(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let s = self.state.read(cx);
        let tracks = s.queue.tracks().to_vec();
        let current = s.queue.current_index();
        let state = self.state.clone();

        div()
            .id("queue-panel")
            .absolute()
            .top(super::title_bar::title_bar_height())
            .right_0()
            .bottom(player_bar_height())
            .w(sz(380.))
            .occlude()
            .bg(theme.popover)
            .border_l_1()
            .border_color(theme.border)
            .shadow_lg()
            .child(
                v_flex()
                    .size_full()
                    .child(
                        h_flex()
                            .px_5()
                            .py_4()
                            .items_center()
                            .justify_between()
                            .child(
                                v_flex()
                                    .child(div().text_lg().font_bold().child("播放队列"))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format!("共 {} 首", tracks.len())),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Button::new("clear-queue")
                                            .ghost()
                                            .small()
                                            .icon(lucide("trash"))
                                            .tooltip("清空")
                                            .disabled(tracks.is_empty())
                                            .on_click({
                                                let state = state.clone();
                                                move |_, _, cx| {
                                                    state.update(cx, |s, cx| s.clear_queue(cx))
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new("close-queue")
                                            .ghost()
                                            .small()
                                            .icon(IconName::Close)
                                            .on_click({
                                                let state = state.clone();
                                                move |_, _, cx| {
                                                    state.update(cx, |s, cx| {
                                                        s.show_queue = false;
                                                        cx.notify();
                                                    })
                                                }
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("queue-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.queue_scroll)
                            .px_2()
                            .pb_4()
                            .children(tracks.into_iter().enumerate().map(|(i, t)| {
                                let is_current = current == Some(i);
                                let play_state = state.clone();
                                let remove_state = state.clone();
                                h_flex()
                                    .id(SharedString::from(format!("q-{i}-{}", t.id())))
                                    .group("qrow")
                                    .px_3()
                                    .py_2()
                                    .gap_3()
                                    .rounded(theme.radius)
                                    .items_center()
                                    .cursor_pointer()
                                    .when(is_current, |r| r.bg(theme.list_active))
                                    .hover(|r| r.bg(theme.list_hover))
                                    .on_click(move |_, _, cx| {
                                        play_state.update(cx, |s, cx| s.play_queue_index(i, cx))
                                    })
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .truncate()
                                                    .when(is_current, |d| {
                                                        d.text_color(theme.primary)
                                                    })
                                                    .child(t.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .truncate()
                                                    .text_color(theme.muted_foreground)
                                                    .child(t.artist_names()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .group_hover("qrow", |d| d.invisible())
                                            .child(format_duration(t.duration_ms)),
                                    )
                                    .child(
                                        div()
                                            .id("rm")
                                            .absolute()
                                            .right_3()
                                            .invisible()
                                            .group_hover("qrow", |d| d.visible())
                                            .text_color(theme.muted_foreground)
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                remove_state
                                                    .update(cx, |s, cx| s.remove_from_queue(i, cx))
                                            })
                                            .child(Icon::new(IconName::Close).small()),
                                    )
                                    .relative()
                            })),
                    ),
            )
    }
}
