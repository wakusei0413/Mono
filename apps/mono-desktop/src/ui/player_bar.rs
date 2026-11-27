use super::widgets::lucide;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Selectable as _, Sizable as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_audio::PlaybackState;
use mono_core::{PlayMode, format_duration};

use super::MonoApp;
use super::widgets::{cover, own_icon, sz};
use crate::assets::own;

pub fn player_bar_height() -> Pixels {
    sz(80.)
}

impl MonoApp {
    pub(super) fn render_player_bar(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let s = self.state.read(cx);
        let track = s.current_track().cloned();
        let status = s.status.clone();
        let mode = s.settings.mode;
        let quality = s.settings.quality;
        let volume = s.settings.volume;
        let liked = track.as_ref().is_some_and(|t| s.is_liked(t));
        let show_lyrics = s.show_lyrics;
        let show_queue = s.show_queue;
        let has_track = track.is_some();
        let loading = status.state == PlaybackState::Loading;
        let playing = matches!(
            status.state,
            PlaybackState::Playing | PlaybackState::Loading
        );
        let state = self.state.clone();

        let mode_icon = match mode {
            PlayMode::RepeatAll => lucide("repeat"),
            PlayMode::RepeatOne => lucide("repeat-1"),
            PlayMode::Shuffle => lucide("shuffle"),
        };
        let volume_icon = match volume {
            v if v <= 0.001 => lucide("volume-x"),
            v if v < 0.5 => lucide("volume-1"),
            _ => lucide("volume-2"),
        };

        v_flex()
            .w_full()
            .flex_none()
            .bg(theme.background)
            .border_t_1()
            .border_color(theme.border)
            // Thin progress slider across the full width.
            .child(
                div()
                    .w_full()
                    .h(sz(10.))
                    .mt(sz(-6.))
                    .px_0()
                    .child(Slider::new(&self.progress).disabled(!has_track)),
            )
            .child(
                h_flex()
                    .h(player_bar_height() - sz(6.))
                    .px_5()
                    .gap_4()
                    .items_center()
                    // Left: now playing
                    .child(
                        h_flex()
                            .w(sz(320.))
                            .flex_none()
                            .gap_3()
                            .items_center()
                            .when_some(track.clone(), |this, t| {
                                let state = state.clone();
                                let state_like = state.clone();
                                let t_like = t.clone();
                                this.child(
                                    div()
                                        .id("now-cover")
                                        .cursor_pointer()
                                        .rounded_md()
                                        .on_click(move |_, _, cx| {
                                            state.update(cx, |s, cx| {
                                                s.show_lyrics = !s.show_lyrics;
                                                cx.notify();
                                            })
                                        })
                                        .child(cover(t.album.cover_url.as_deref(), 52., cx)),
                                )
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .flex_1()
                                        .gap_0p5()
                                        .child(div().text_sm().truncate().child(t.name.clone()))
                                        .child(
                                            div()
                                                .text_xs()
                                                .truncate()
                                                .text_color(theme.muted_foreground)
                                                .child(t.artist_names()),
                                        ),
                                )
                                .child(
                                    Button::new("like-now")
                                        .ghost()
                                        .small()
                                        .map(|b| {
                                            if liked {
                                                b.icon(
                                                    own_icon(own::HEART_FILL)
                                                        .text_color(theme.primary),
                                                )
                                            } else {
                                                b.icon(IconName::Heart)
                                            }
                                        })
                                        .tooltip(if liked { "取消喜欢" } else { "喜欢" })
                                        .on_click(move |_, _, cx| {
                                            state_like
                                                .update(cx, |s, cx| s.toggle_like(&t_like, cx))
                                        }),
                                )
                            })
                            .when(!has_track, |this| {
                                this.child(
                                    div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child("Mono · 单声道"),
                                )
                            }),
                    )
                    // Center: transport controls
                    .child(
                        h_flex()
                            .flex_1()
                            .justify_center()
                            .gap_4()
                            .items_center()
                            .child(
                                Button::new("mode")
                                    .ghost()
                                    .icon(mode_icon)
                                    .tooltip(mode.label())
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.cycle_mode(cx))
                                    }),
                            )
                            .child(
                                Button::new("prev")
                                    .ghost()
                                    .icon(own_icon(own::PREV))
                                    .disabled(!has_track)
                                    .tooltip("上一首 (Ctrl+←)")
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.previous(cx))
                                    }),
                            )
                            .child(
                                div()
                                    .id("play")
                                    .size(sz(48.))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(theme.primary)
                                    .text_color(theme.primary_foreground)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.primary_hover))
                                    .active(|s| s.bg(theme.primary_active))
                                    .child(if playing && !loading {
                                        own_icon(own::PAUSE).size_5()
                                    } else if loading {
                                        Icon::new(IconName::LoaderCircle).size_5()
                                    } else {
                                        own_icon(own::PLAY).size_5()
                                    })
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.toggle_play(cx))
                                    }),
                            )
                            .child(
                                Button::new("next")
                                    .ghost()
                                    .icon(own_icon(own::NEXT))
                                    .disabled(!has_track)
                                    .tooltip("下一首 (Ctrl+→)")
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.next(cx))
                                    }),
                            )
                            .child(
                                Button::new("queue")
                                    .ghost()
                                    .icon(lucide("list-music"))
                                    .selected(show_queue)
                                    .tooltip("播放队列")
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| {
                                            state.update(cx, |s, cx| {
                                                s.show_queue = !s.show_queue;
                                                cx.notify();
                                            })
                                        }
                                    }),
                            ),
                    )
                    // Right: time, quality, lyrics, volume
                    .child(
                        h_flex()
                            .w(sz(320.))
                            .flex_none()
                            .justify_end()
                            .gap_2()
                            .items_center()
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!(
                                    "{} / {}",
                                    format_duration(status.position.as_millis() as u64),
                                    format_duration(status.duration.as_millis() as u64)
                                ),
                            ))
                            .child(
                                div()
                                    .px_1p5()
                                    .py(sz(1.))
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(theme.muted_foreground.opacity(0.6))
                                    .text_color(theme.muted_foreground)
                                    .text_xs()
                                    .child(quality.label()),
                            )
                            .child(
                                Button::new("lyrics")
                                    .ghost()
                                    .icon(lucide("mic-vocal"))
                                    .selected(show_lyrics)
                                    .disabled(!has_track)
                                    .tooltip("歌词 (Ctrl+L)")
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| {
                                            state.update(cx, |s, cx| {
                                                s.show_lyrics = !s.show_lyrics;
                                                cx.notify();
                                            })
                                        }
                                    }),
                            )
                            .child(Button::new("mute").ghost().icon(volume_icon).on_click({
                                let state = state.clone();
                                move |_, _, cx| {
                                    state.update(cx, |s, cx| {
                                        let v = if s.settings.volume > 0.0 { 0.0 } else { 0.8 };
                                        s.set_volume(v, cx)
                                    })
                                }
                            }))
                            .child(div().w(sz(90.)).child(Slider::new(&self.volume))),
                    ),
            )
    }
}
