//! Full-window "now playing" page with spring-scrolled lyrics.

use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::component::{IconName, StyledExt as _, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::MonoApp;
use super::player_bar::player_bar_height;
use super::widgets::{cover, sz, thumb};
use crate::state::Load;
use crate::theme::MonoTheme;

/// How long auto-follow pauses after the user scrolls the lyrics manually.
const MANUAL_SCROLL_HOLD: Duration = Duration::from_secs(3);

pub struct LyricsScroll {
    handle: ScrollHandle,
    /// Offset we set last frame; any other value means the user scrolled.
    last_set: Option<Pixels>,
    user_scrolled_at: Option<Instant>,
    track_id: Option<String>,
}

impl Default for LyricsScroll {
    fn default() -> Self {
        Self {
            handle: ScrollHandle::new(),
            last_set: None,
            user_scrolled_at: None,
            track_id: None,
        }
    }
}

impl LyricsScroll {
    /// Spring the scroll offset towards centering line `active`.
    fn follow(&mut self, active: Option<usize>, stiffness: f32, window: &mut Window) {
        let current = self.handle.offset().y;
        if let Some(last) = self.last_set
            && (last - current).abs() > sz(1.)
        {
            self.user_scrolled_at = Some(Instant::now());
        }
        if self
            .user_scrolled_at
            .is_some_and(|t| t.elapsed() < MANUAL_SCROLL_HOLD)
        {
            self.last_set = Some(current);
            window.request_animation_frame();
            return;
        }
        let viewport = self.handle.bounds();
        // Children: [top spacer, lines..., bottom spacer].
        let Some(line) = self.handle.bounds_for_item(active.map_or(0, |i| i + 1)) else {
            self.last_set = None;
            window.request_animation_frame();
            return;
        };
        let anchor = viewport.top() + viewport.size.height * 0.38;
        let max = self.handle.max_offset().y;
        let target = (anchor - (line.top() + line.size.height / 2.)).clamp(-max, sz(0.));
        let delta = target - current;
        let next = if delta.abs() < sz(0.5) {
            target
        } else {
            current + delta * stiffness.clamp(0.02, 1.0)
        };
        if next != current {
            self.handle.set_offset(point(sz(0.), next));
            window.request_animation_frame();
        }
        self.last_set = Some(next);
    }
}

impl MonoApp {
    pub(super) fn render_lyrics(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mono = MonoTheme::get(cx).clone();
        let s = self.state.read(cx);
        let Some(track) = s.current_track().cloned() else {
            return div().into_any_element();
        };
        let position_ms = s.status.position.as_millis() as u64 + 150; // feel ahead slightly
        let lyrics = s.lyrics.clone();
        let state = self.state.clone();

        if self.lyrics.track_id.as_deref() != Some(track.id()) {
            self.lyrics.track_id = Some(track.id().to_string());
            self.lyrics.user_scrolled_at = None;
            self.lyrics.last_set = None;
            self.lyrics.handle.set_offset(point(sz(0.), sz(0.)));
        }

        let active = lyrics.ready().and_then(|l| l.line_at(position_ms));
        if lyrics.ready().is_some_and(|l| !l.is_empty()) {
            self.lyrics
                .follow(active, mono.lyric_scroll_stiffness, window);
        }

        let viewport_h = window.viewport_size().height - player_bar_height() - sz(200.);
        let fs = sz(mono.lyric_font_size);

        let lines: AnyElement = match &lyrics {
            Load::Ready(l) if !l.is_empty() => div()
                .id("lyrics-scroll")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.lyrics.handle)
                .child(div().h(viewport_h * 0.4))
                .children(l.lines.iter().enumerate().map(|(i, line)| {
                    let is_active = Some(i) == active;
                    let state = state.clone();
                    let at = line.time_ms;
                    v_flex()
                        .id(("lyric", i))
                        .py_3()
                        .px_3()
                        .gap_1()
                        .rounded_lg()
                        .cursor_pointer()
                        .hover(|s| s.bg(white().opacity(0.06)))
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| s.seek(Duration::from_millis(at), cx))
                        })
                        .text_color(white().opacity(if is_active { 1.0 } else { 0.38 }))
                        .child(
                            div()
                                .text_size(fs)
                                .line_height(fs * 1.35)
                                .font_bold()
                                .child(line.text.clone()),
                        )
                        .when_some(line.translation.clone(), |d, tr| {
                            d.child(div().text_size(fs * 0.62).child(tr))
                        })
                }))
                .child(div().h(viewport_h * 0.6))
                .into_any_element(),
            Load::Loading | Load::Idle => div()
                .text_color(white().opacity(0.5))
                .child("歌词加载中…")
                .into_any_element(),
            _ => div()
                .text_color(white().opacity(0.5))
                .text_size(fs)
                .child("纯音乐，请欣赏")
                .into_any_element(),
        };

        let backdrop = track.album.cover_url.clone();
        div()
            .id("lyrics-page")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom(player_bar_height())
            .overflow_hidden()
            .bg(rgb(0x1f2326))
            .occlude()
            // Ambient backdrop: a tiny thumbnail upscaled is naturally blurred,
            // so we get the "flowing color" look without any blur pass.
            .when_some(backdrop.clone(), |d, url| {
                d.child(
                    img(thumb(&url, 8.))
                        .absolute()
                        .top(sz(-80.))
                        .left(sz(-80.))
                        .size_full()
                        .w(window.viewport_size().width + sz(160.))
                        .h(window.viewport_size().height + sz(160.))
                        .object_fit(ObjectFit::Cover)
                        .opacity(0.9),
                )
            })
            .child(div().absolute().size_full().bg(linear_gradient(
                180.,
                linear_color_stop(black().opacity(0.35), 0.),
                linear_color_stop(black().opacity(0.6), 1.),
            )))
            .child(
                h_flex()
                    .relative()
                    .size_full()
                    .px_16()
                    .gap_16()
                    // Left: artwork
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .items_center()
                            .justify_center()
                            .child(div().rounded(sz(16.)).shadow_2xl().child(cover(
                                track.album.cover_url.as_deref(),
                                340.,
                                cx,
                            ))),
                    )
                    // Right: title + lyrics
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .pt_16()
                            .gap_2()
                            .text_color(white())
                            .child(
                                div()
                                    .text_2xl()
                                    .font_bold()
                                    .line_clamp(2)
                                    .child(track.name.clone()),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(white().opacity(0.65))
                                    .child(format!(
                                        "{} · {}",
                                        track.artist_names(),
                                        track.album.name
                                    )),
                            )
                            .child(div().flex_1().min_h_0().mt_4().child(lines)),
                    ),
            )
            // Own title bar so the window stays draggable / closable here.
            .child(
                div().absolute().top_0().left_0().right_0().child(
                    TitleBar::new()
                        .h(super::title_bar::title_bar_height())
                        .bg(transparent_black())
                        .border_b_0()
                        .text_color(white())
                        .child(
                            // `occlude` keeps the drag area from eating the click.
                            div().occlude().child(
                                Button::new("close-lyrics")
                                    .ghost()
                                    .icon(IconName::ChevronDown)
                                    .text_color(white())
                                    .tooltip("收起 (Ctrl+L)")
                                    .on_click({
                                        let state = self.state.clone();
                                        move |_, _, cx| {
                                            state.update(cx, |s, cx| {
                                                s.show_lyrics = false;
                                                cx.notify();
                                            })
                                        }
                                    }),
                            ),
                        ),
                ),
            )
            .into_any_element()
    }
}
