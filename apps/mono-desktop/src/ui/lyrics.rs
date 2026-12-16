//! Full-window "now playing" page with spring-scrolled lyrics.

use crate::theme::ThemeExt as _;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, IconName, StyledExt as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Chapter, format_duration};
use rust_i18n::t;

use super::MonoApp;
use super::player_bar::player_bar_height;
use super::selection::{Marker, Selection};
use super::widgets::{
    BAR_COVER, album_link, artist_links, cover_frame, cover_image, layered_cover, sz,
};
use crate::state::{AppState, Load, NowTab};
use crate::theme::MonoTheme;

use super::motion::{FrameClock, PlaybackClock, Smoother, lerp};

pub(super) const BIG_COVER: f32 = 490.;

fn artwork_shadow(progress: f32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: black().opacity(progress * 0.4),
        offset: point(px(0.), sz(24. * progress)),
        blur_radius: sz(60. * progress),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// Shared slot an element writes its window-space bounds into while painting.
pub type BoundsCell = Rc<Cell<Option<Bounds<Pixels>>>>;

/// Bounds of the player-bar cover plus the window height at measure time
/// (the bar is bottom-anchored, so a later resize shifts it vertically).
pub type BarCoverCell = Rc<Cell<Option<(Bounds<Pixels>, Pixels)>>>;

pub fn measure_bar(cell: BarCoverCell) -> impl IntoElement {
    canvas(
        move |bounds, window, _| cell.set(Some((bounds, window.viewport_size().height))),
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// How long auto-follow pauses after the user scrolls the lyrics manually.
const MANUAL_SCROLL_HOLD: Duration = Duration::from_secs(3);

pub struct LyricsScroll {
    handle: ScrollHandle,
    /// Offset we set last frame; any other value means the user scrolled.
    last_set: Option<Pixels>,
    user_scrolled_at: Option<Instant>,
    track_id: Option<String>,
    /// Smooth 60/120 fps playback clock shared with the floating desktop
    /// lyrics, so both windows land on the same syllable.
    playback_clock: PlaybackClock,
    /// Real delta-time clock for follow motion. The old per-frame
    /// `current += delta * stiffness` made following 2.4x faster on 144 Hz;
    /// this makes the same setting feel identical at every refresh rate.
    clock: FrameClock,
    /// Owns the follow value so retargeting (track change, stiffness edit)
    /// cannot introduce a positional jump.
    smoother: Smoother,
}

impl Default for LyricsScroll {
    fn default() -> Self {
        Self {
            handle: ScrollHandle::new(),
            last_set: None,
            user_scrolled_at: None,
            track_id: None,
            playback_clock: PlaybackClock::default(),
            clock: FrameClock::new(),
            smoother: Smoother::new(0., 8.),
        }
    }
}

impl LyricsScroll {
    /// Follow the active lyric line with frame-rate-independent exponential
    /// smoothing. `stiffness` is the user-facing 0.04..=0.40 feel knob; it is
    /// converted once into a rate (1/s) that reproduces the old 60 Hz response
    /// exactly, then integrated against the real delta time.
    fn follow(&mut self, active: Option<usize>, stiffness: f32, window: &mut Window) {
        let dt = self.clock.tick();
        let current = self.handle.offset().y;
        // Keep the smoother anchored to the real scroll offset: a user drag or
        // a viewport resize can change it without going through the smoother.
        if (self.smoother.value() - current.as_f32()).abs() > sz(1.).as_f32() {
            self.smoother = Smoother::new(current.as_f32(), 8.);
        }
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
        let next = if delta.abs() < sz(0.5) || super::motion::reduced_motion() {
            target
        } else {
            // Solve k so a 60 Hz step is identical to the legacy
            // `current + delta * stiffness`, then integrate with real dt.
            let s = stiffness.clamp(0.02, 0.98);
            self.smoother.set_rate(-60.0 * (1.0 - s).ln());
            px(self.smoother.advance(target.as_f32(), dt))
        };
        if next != current {
            self.handle.set_offset(point(sz(0.), next));
            window.request_animation_frame();
        }
        self.last_set = Some(next);
    }
}

impl MonoApp {
    /// The artwork travelling between the player bar and the lyrics page
    /// while the page slides (shared-element transition).
    pub(super) fn render_cover_flight(
        &self,
        progress: f32,
        window: &Window,
        cx: &App,
    ) -> Option<AnyElement> {
        let (mut from, height_then) = self.bar_cover_bounds.get()?;
        from.origin.y += window.viewport_size().height - height_then;
        let to = self.lyrics_cover_bounds.get()?;
        let url = self
            .state
            .read(cx)
            .current_track()?
            .album
            .cover_url
            .clone()?;
        let x = lerp(from.origin.x.as_f32(), to.origin.x.as_f32(), progress);
        let y = lerp(from.origin.y.as_f32(), to.origin.y.as_f32(), progress);
        let size = lerp(from.size.width.as_f32(), to.size.width.as_f32(), progress);
        let radius = sz(lerp(6., 16., progress));
        Some(
            cover_frame(
                radius,
                transparent_black(),
                [
                    cover_image(&url, BAR_COVER, radius),
                    cover_image(&url, BIG_COVER, radius),
                ],
            )
            .absolute()
            .left(px(x))
            .top(px(y))
            .size(px(size))
            .shadow(artwork_shadow(progress))
            .into_any_element(),
        )
    }

    pub(super) fn render_lyrics(
        &mut self,
        progress: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ink = white();
        let mono = MonoTheme::get(cx).clone();
        let s = self.state.read(cx);
        let Some(track) = s.current_track().cloned() else {
            return div().into_any_element();
        };
        let status_pos_ms = s.status.position.as_millis() as u64;
        let playing = s.status.state == mono_audio::PlaybackState::Playing;
        let speed = s.settings.speed;
        let transcript_mode = s.settings.transcript_mode;
        let show_translation = s.settings.show_lyric_translation;
        let show_romaji = s.settings.show_lyric_romaji;
        let lyric_offset_ms = s.lyric_offset_ms;
        let lyrics = s.lyrics.clone();
        let has_lyrics = lyrics.ready().is_some_and(|l| !l.is_empty());
        let has_translation = lyrics.ready().is_some_and(|l| l.has_translation());
        let has_romaji = lyrics.ready().is_some_and(|l| l.has_romaji());
        let chapters = s.chapters.clone();
        let has_chapters = !chapters.is_empty();
        let state = self.state.clone();
        let tab = s.now_tab;
        let supports_comments = s
            .provider_caps(track.key.provider)
            .has(mono_core::Capability::Comments);
        let active_tab = match tab {
            NowTab::Comments if supports_comments => NowTab::Comments,
            NowTab::Chapters if has_chapters => NowTab::Chapters,
            _ => NowTab::Lyrics,
        };
        let comment_total = s.comments.ready().map(|c| c.total);
        let accent = cx.theme().primary;

        if self.lyrics.track_id.as_deref() != Some(track.id()) {
            self.lyrics.track_id = Some(track.id().to_string());
            self.lyrics.user_scrolled_at = None;
            self.lyrics.last_set = None;
            self.lyrics.playback_clock.reset(status_pos_ms);
            self.lyrics.clock.reset();
            self.lyrics.smoother = Smoother::new(0., 8.);
            self.lyrics.handle.set_offset(point(sz(0.), sz(0.)));
        }

        let smooth_ms =
            self.lyrics
                .playback_clock
                .smooth_position_ms(status_pos_ms, playing, speed);
        let has_words = !transcript_mode && lyrics.ready().is_some_and(|l| l.has_word_timing());
        // Line-level LRC feels snappier ~150ms ahead; word-by-word YRC/QRC is
        // already syllable-accurate so keep a tiny 40ms audio-buffer compensation.
        let lead_ms = if has_words { 40 } else { 150 };
        let position_ms =
            (smooth_ms.saturating_add(lead_ms) as i64 + lyric_offset_ms).max(0) as u64;

        let active = lyrics.ready().and_then(|l| l.line_at(position_ms));
        if active_tab == NowTab::Lyrics && lyrics.ready().is_some_and(|l| !l.is_empty()) {
            self.lyrics
                .follow(active, mono.lyric_scroll_stiffness, window);
            if has_words && playing {
                window.request_animation_frame();
            }
        }
        let active_chapter_idx = chapters.iter().rposition(|c| c.start_ms <= status_pos_ms);
        let active_chapter_title =
            active_chapter_idx.and_then(|i| chapters.get(i).map(|c| c.title.clone()));

        let viewport_h = window.viewport_size().height - player_bar_height() - sz(200.);
        let fs = sz(mono.lyric_font_size);
        let active_fs = fs * 1.12;
        let active_lh = active_fs * 1.36;
        let inactive_fs = fs * 0.96;
        let inactive_lh = inactive_fs * 1.35;
        let mut active_font = window.text_style().font();
        let theme_font = &cx.theme().font_family;
        if !theme_font.is_empty() {
            active_font.family = theme_font.clone();
        }
        active_font.weight = FontWeight::BOLD;

        let lines: AnyElement = match &lyrics {
            Load::Ready(l) if !l.is_empty() && transcript_mode => {
                let mut rows: Vec<AnyElement> = Vec::with_capacity(l.lines.len());
                for (i, line) in l.lines.iter().enumerate() {
                    let is_active = Some(i) == active;
                    let state = state.clone();
                    let at = line.time_ms;
                    rows.push(
                        h_flex()
                            .id(("transcript", i))
                            .items_start()
                            .gap_3()
                            .py_2()
                            .px_3()
                            .rounded_lg()
                            .border_l_2()
                            .border_color(if is_active {
                                accent
                            } else {
                                transparent_black()
                            })
                            .when(is_active, |d| d.bg(ink.opacity(0.11)))
                            .cursor_pointer()
                            .hover(|s| s.bg(ink.opacity(if is_active { 0.14 } else { 0.06 })))
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| s.seek(Duration::from_millis(at), cx))
                            })
                            .child(
                                div()
                                    .w(sz(44.))
                                    .flex_none()
                                    .pt(sz(2.))
                                    .text_xs()
                                    .text_color(if is_active {
                                        ink.opacity(0.85)
                                    } else {
                                        ink.opacity(0.38)
                                    })
                                    .child(format_duration(at)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_size(sz(15.5))
                                            .line_height(sz(25.))
                                            .when(is_active, |d| d.font_semibold())
                                            .text_color(if is_active {
                                                ink
                                            } else {
                                                ink.opacity(0.68)
                                            })
                                            .child(line.text.clone()),
                                    )
                                    .when_some(
                                        show_romaji.then(|| line.romaji.clone()).flatten(),
                                        |d, rm| {
                                            d.child(
                                                div()
                                                    .text_size(sz(12.5))
                                                    .line_height(sz(19.))
                                                    .text_color(ink.opacity(if is_active {
                                                        0.62
                                                    } else {
                                                        0.34
                                                    }))
                                                    .child(rm),
                                            )
                                        },
                                    )
                                    .when_some(
                                        show_translation
                                            .then(|| line.translation.clone())
                                            .flatten(),
                                        |d, tr| {
                                            d.child(
                                                div()
                                                    .text_size(sz(13.))
                                                    .line_height(sz(20.))
                                                    .text_color(ink.opacity(if is_active {
                                                        0.72
                                                    } else {
                                                        0.42
                                                    }))
                                                    .child(tr),
                                            )
                                        },
                                    ),
                            )
                            .into_any_element(),
                    );
                }
                div()
                    .id("lyrics-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.lyrics.handle)
                    .child(div().h(sz(16.)))
                    .children(rows)
                    .child(div().h(viewport_h * 0.45))
                    .into_any_element()
            }
            Load::Ready(l) if !l.is_empty() => {
                let mut rows: Vec<AnyElement> = Vec::with_capacity(l.lines.len());
                for (i, line) in l.lines.iter().enumerate() {
                    let is_active = Some(i) == active;
                    let state = state.clone();
                    let at = line.time_ms;
                    let dim_opacity = match active {
                        Some(act) => match i.abs_diff(act) {
                            0 => 1.0,
                            1 => 0.42,
                            2 => 0.28,
                            3 => 0.20,
                            _ => 0.15,
                        },
                        None => {
                            if i <= 1 {
                                0.36
                            } else {
                                0.22
                            }
                        }
                    };
                    let text_el: AnyElement = if is_active && !line.words.is_empty() {
                        let mut word_els: Vec<AnyElement> = Vec::with_capacity(line.words.len());
                        for w in &line.words {
                            let p = if position_ms <= w.time_ms {
                                0.0
                            } else if w.duration_ms == 0
                                || position_ms >= w.time_ms.saturating_add(w.duration_ms)
                            {
                                1.0
                            } else {
                                (position_ms - w.time_ms) as f32 / w.duration_ms as f32
                            };
                            word_els.push(render_word_sweep(
                                ink,
                                &w.text,
                                p,
                                &active_font,
                                active_fs,
                                active_lh,
                                window,
                            ));
                        }
                        div()
                            .flex()
                            .flex_wrap()
                            .items_end()
                            .children(word_els)
                            .into_any_element()
                    } else {
                        div()
                            .text_size(if is_active { active_fs } else { inactive_fs })
                            .line_height(if is_active { active_lh } else { inactive_lh })
                            .font_bold()
                            .text_color(ink.opacity(dim_opacity))
                            .child(line.text.clone())
                            .into_any_element()
                    };
                    rows.push(
                        v_flex()
                            .id(("lyric", i))
                            .py_3()
                            .px_3()
                            .gap_1()
                            .rounded_lg()
                            .cursor_pointer()
                            .hover(|s| s.bg(ink.opacity(0.06)))
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| s.seek(Duration::from_millis(at), cx))
                            })
                            .child(text_el)
                            .when_some(
                                show_romaji.then(|| line.romaji.clone()).flatten(),
                                |d, rm| {
                                    d.child(
                                        div()
                                            .text_size(fs * 0.56)
                                            .text_color(ink.opacity(if is_active {
                                                0.66
                                            } else {
                                                (dim_opacity * 0.62).max(0.12)
                                            }))
                                            .child(rm),
                                    )
                                },
                            )
                            .when_some(
                                show_translation.then(|| line.translation.clone()).flatten(),
                                |d, tr| {
                                    d.child(
                                        div()
                                            .text_size(fs * 0.62)
                                            .text_color(ink.opacity(if is_active {
                                                0.78
                                            } else {
                                                (dim_opacity * 0.72).max(0.14)
                                            }))
                                            .child(tr),
                                    )
                                },
                            )
                            .into_any_element(),
                    );
                }
                div()
                    .id("lyrics-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.lyrics.handle)
                    .child(div().h(viewport_h * 0.4))
                    .children(rows)
                    .child(div().h(viewport_h * 0.6))
                    .into_any_element()
            }
            Load::Loading | Load::Idle => div()
                .text_color(ink.opacity(0.5))
                .child(t!("lyrics.loading"))
                .into_any_element(),
            _ => div()
                .text_color(ink.opacity(0.5))
                .text_size(fs)
                .child(t!("lyrics.instrumental"))
                .into_any_element(),
        };

        // Slides up from the bottom edge.
        let page_h = window.viewport_size().height;
        let offset = page_h * (1.0 - progress);
        let in_flight = self.lyrics_reveal.is_moving();
        let cover_cell = self.lyrics_cover_bounds.clone();
        if playing && progress > 0.05 && !super::motion::reduced_motion() {
            self.backdrop
                .tick_flow(window, cx, |this| &mut this.backdrop);
        } else if !playing {
            self.backdrop.pause_flow(cx);
        }
        let backdrop_layer = self.backdrop.render(window);
        let glass_layer = self.backdrop.render_glass(window);
        let horizontal_inset = sz(56.);
        let column_gap = sz(56.);
        let column_width = (window.viewport_size().width - horizontal_inset * 2. - column_gap) / 2.;
        let cover_limit = column_width.min(page_h - player_bar_height() - sz(108.));
        let cover_size = BIG_COVER
            .min(cover_limit.as_f32() / super::widgets::scale())
            .max(1.);
        let page = div()
            .id("lyrics-page")
            .absolute()
            .top(offset)
            .left_0()
            .right_0()
            .h(page_h)
            .overflow_hidden()
            .when(!self.glass, |page| page.bg(rgb(0x161a21)))
            .occlude()
            // Cover-derived color-blended Oklab mesh backdrop. When Windows
            // background blur is active, render it translucently so the real
            // blurred desktop fuses with the cover's flowing color mesh.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .overflow_hidden()
                    .when(self.glass, |d| d.opacity(0.76))
                    .child(backdrop_layer),
            )
            // Aligned GPU-blurred mesh strip under the bottom player bar.
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .h(player_bar_height())
                    .overflow_hidden()
                    .when(self.glass, |d| d.opacity(0.78))
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .w_full()
                            .h(page_h)
                            .child(glass_layer),
                    ),
            )
            .when(self.glass, |page| {
                // Subtle Windows Aero-inspired optical glass cues: crisp outer
                // specular bevel, inner highlight, and a low-alpha angled sheen
                // that fades before the lyrics column.
                let rim = white().opacity(0.26);
                let inner_rim = white().opacity(0.07);
                let shade = black().opacity(0.32);
                let sheen = white().opacity(0.075);
                page.child(div().absolute().inset_0().bg(linear_gradient(
                    122.,
                    linear_color_stop(sheen, 0.0),
                    linear_color_stop(white().opacity(0.0), 0.44),
                )))
                .child(
                    div()
                        .absolute()
                        .inset(px(1.))
                        .border_t_1()
                        .border_l_1()
                        .border_color(inner_rim),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_t_1()
                        .border_l_1()
                        .border_color(rim),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_b_1()
                        .border_r_1()
                        .border_color(shade),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .left_0()
                        .w_full()
                        .h(px(28.))
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(white().opacity(0.07), 0.),
                            linear_color_stop(transparent_black(), 1.),
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w_full()
                        .h(px(20.))
                        .bg(linear_gradient(
                            0.,
                            linear_color_stop(shade, 0.),
                            linear_color_stop(transparent_black(), 1.),
                        )),
                )
            })
            .child(
                h_flex()
                    .relative()
                    .size_full()
                    .pb(player_bar_height())
                    .px(horizontal_inset)
                    .gap(column_gap)
                    // Left: artwork (+ current chapter pill when present)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .items_center()
                            .justify_center()
                            .gap_4()
                            .child(
                                div()
                                    .relative()
                                    .rounded(sz(16.))
                                    .shadow(artwork_shadow(1.))
                                    .when(in_flight, |d| d.opacity(0.))
                                    .child(layered_cover(
                                        track.album.cover_url.as_deref(),
                                        cover_size,
                                        BIG_COVER,
                                        cx,
                                    ))
                                    // Record the resting position (minus the slide offset).
                                    .child(
                                        canvas(
                                            move |b, _, _| {
                                                cover_cell.set(Some(Bounds {
                                                    origin: point(b.origin.x, b.origin.y - offset),
                                                    size: b.size,
                                                }))
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .size_full(),
                                    ),
                            )
                            .when_some(active_chapter_title.clone(), |d, ch_title| {
                                let state = state.clone();
                                d.child(
                                    div()
                                        .id("np-current-chapter")
                                        .max_w(sz(cover_size))
                                        .px_3()
                                        .py_1()
                                        .rounded_full()
                                        .bg(ink.opacity(0.10))
                                        .hover(|s| s.bg(ink.opacity(0.16)))
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(ink.opacity(0.85))
                                        .truncate()
                                        .on_click(move |_, _, cx| {
                                            state.update(cx, |s, cx| {
                                                s.set_now_tab(NowTab::Chapters, cx)
                                            })
                                        })
                                        .child(ch_title),
                                )
                            }),
                    )
                    // Right: title + lyrics
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .pt_16()
                            .gap_2()
                            .text_color(ink)
                            // Title -> album, each artist -> artist page, album -> album.
                            // `px_3` matches the lyric rows' inner padding so the
                            // title, the tabs and the lyrics share one left edge.
                            .child(
                                album_link(
                                    &state,
                                    &track,
                                    "np-title",
                                    track.name.clone(),
                                    ink.opacity(0.8),
                                )
                                .px_3()
                                .text_2xl()
                                .font_bold(),
                            )
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .px_3()
                                    .gap_1()
                                    .text_sm()
                                    .text_color(ink.opacity(0.65))
                                    .child(artist_links(&state, &track, ink.opacity(0.65), ink))
                                    .when(!track.album.name.is_empty(), |d| {
                                        d.child(div().flex_none().child("·")).child(album_link(
                                            &state,
                                            &track,
                                            "np-album",
                                            track.album.name.clone(),
                                            ink,
                                        ))
                                    }),
                            )
                            .child(now_header_bar(
                                ink,
                                &state,
                                active_tab,
                                transcript_mode,
                                supports_comments,
                                comment_total,
                                has_chapters.then_some(chapters.len()),
                            ))
                            .child(
                                div()
                                    .id("lyrics-viewport")
                                    .relative()
                                    .group("lyric-tools-region")
                                    .flex_1()
                                    .min_h_0()
                                    .mt_2()
                                    .child(
                                        div()
                                            .size_full()
                                            .child(match active_tab {
                                                NowTab::Lyrics => lines,
                                                NowTab::Chapters => render_chapters_column(
                                                    ink,
                                                    &state,
                                                    &chapters,
                                                    active_chapter_idx,
                                                    accent,
                                                ),
                                                NowTab::Comments => self.render_comments_column(cx),
                                            })
                                            .with_animation(
                                                ("now-tab-content", active_tab as usize),
                                                Animation::new(
                                                    super::motion::spec::PAGE.duration(),
                                                )
                                                .with_easing(super::motion::spec::PAGE.easing),
                                                |content, t| content.opacity(lerp(0.78, 1., t)),
                                            ),
                                    )
                                    .when(active_tab == NowTab::Lyrics && has_lyrics, |d| {
                                        d.child(lyric_tools(
                                            &state,
                                            has_translation,
                                            show_translation,
                                            has_romaji,
                                            show_romaji,
                                            lyric_offset_ms,
                                        ))
                                    }),
                            ),
                    ),
            )
            // Own title bar so the window stays draggable / closable here.
            .child(
                div().absolute().top_0().left_0().right_0().child(
                    super::title_bar::immersive_title_bar(
                        window,
                        cx,
                        Button::new("close-lyrics")
                            .ghost()
                            .icon(IconName::ChevronDown)
                            .text_color(ink)
                            .tooltip(t!("lyrics.hide"))
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| {
                                    s.show_lyrics = false;
                                    cx.notify();
                                })
                            }),
                    ),
                ),
            );
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(page_h)
            .overflow_hidden()
            .child(page)
            .into_any_element()
    }
}

/// Top control strip on the right side of the now-playing page.
/// Main tabs (`歌词 | 章节 | 评论`, omitting tabs not supported/present)
/// - `逐行 | 全文` display switch alongside the lyric tools
fn now_header_bar(
    ink: Hsla,
    state: &Entity<AppState>,
    current: NowTab,
    transcript_mode: bool,
    supports_comments: bool,
    comments: Option<u64>,
    chapter_count: Option<usize>,
) -> impl IntoElement {
    let tab_selection = Selection::default();
    let mode_selection = Selection::default();
    let tab = |id: &'static str, t: NowTab, label: String| {
        let state = state.clone();
        let active = t == current;
        div()
            .id(id)
            .relative()
            .px_4()
            .py_1p5()
            .rounded_full()
            .text_sm()
            .cursor_pointer()
            .font_semibold()
            .when(active, |d| d.text_color(ink).child(tab_selection.target()))
            .when(!active, |d| {
                d.text_color(ink.opacity(0.6))
                    .hover(|d| d.text_color(ink.opacity(0.9)))
            })
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_now_tab(t, cx)))
            .child(label)
    };
    let show_main_tabs = supports_comments || chapter_count.is_some();
    let mode_btn = |id: &'static str, mode_val: bool, label: String| {
        let state = state.clone();
        let active = transcript_mode == mode_val;
        div()
            .id(id)
            .relative()
            .px_3()
            .py_1()
            .rounded_full()
            .text_xs()
            .cursor_pointer()
            .font_semibold()
            .when(active, |d| d.text_color(ink).child(mode_selection.target()))
            .when(!active, |d| {
                d.text_color(ink.opacity(0.55))
                    .hover(|d| d.text_color(ink.opacity(0.88)))
            })
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_transcript_mode(mode_val, cx)))
            .child(label)
    };

    h_flex()
        .mt_4()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .child(if show_main_tabs {
            h_flex()
                .relative()
                .p_1()
                .gap_1()
                .rounded_full()
                .bg(ink.opacity(0.08))
                .child(tab_selection.indicator(
                    "now-tab-indicator",
                    Marker::Pill,
                    ink.opacity(0.18),
                ))
                .child(tab(
                    "tab-lyrics",
                    NowTab::Lyrics,
                    t!("lyrics.tab").into_owned(),
                ))
                .when_some(chapter_count, |d, n| {
                    d.child(tab(
                        "tab-chapters",
                        NowTab::Chapters,
                        t!("chapters.tab_count", count = n).into_owned(),
                    ))
                })
                .when(supports_comments, |d| {
                    d.child(tab(
                        "tab-comments",
                        NowTab::Comments,
                        match comments {
                            Some(n) => t!(
                                "comments.tab_count",
                                count = super::comments::group_digits(n)
                            )
                            .into_owned(),
                            None => t!("comments.tab").into_owned(),
                        },
                    ))
                })
                .into_any_element()
        } else {
            div().into_any_element()
        })
        .when(current == NowTab::Lyrics, |d| {
            d.child(
                h_flex()
                    .relative()
                    .flex_none()
                    .p_1()
                    .gap_0p5()
                    .rounded_full()
                    .bg(ink.opacity(0.08))
                    .child(mode_selection.indicator(
                        "lyrics-mode-indicator",
                        Marker::Pill,
                        ink.opacity(0.18),
                    ))
                    .child(mode_btn(
                        "mode-lyrics",
                        false,
                        t!("lyrics.mode_line_by_line").into_owned(),
                    ))
                    .child(mode_btn(
                        "mode-transcript",
                        true,
                        t!("lyrics.mode_full_text").into_owned(),
                    )),
            )
        })
}

fn lyric_tools(
    state: &Entity<AppState>,
    has_translation: bool,
    show_translation: bool,
    has_romaji: bool,
    show_romaji: bool,
    lyric_offset_ms: i64,
) -> impl IntoElement {
    let offset_label = if lyric_offset_ms == 0 {
        "0.0s".to_string()
    } else {
        format!("{:+.1}s", lyric_offset_ms as f64 / 1000.0)
    };
    let st_tr = state.clone();
    let st_rm = state.clone();
    let st_minus = state.clone();
    let st_reset = state.clone();
    let st_plus = state.clone();
    h_flex()
        .absolute()
        .right_3()
        .bottom_3()
        .invisible()
        .group_hover("lyric-tools-region", |d| d.visible())
        .items_center()
        .gap_2()
        .p_1()
        .rounded_full()
        .bg(black().opacity(0.52))
        .border_1()
        .border_color(white().opacity(0.15))
        .when(has_translation || has_romaji, |h| {
            h.child(
                h_flex()
                    .p_1()
                    .gap_0p5()
                    .rounded_full()
                    .bg(white().opacity(0.08))
                    .when(has_translation, |b| {
                        b.child(
                            div()
                                .id("lyric-toggle-tr")
                                .px_2p5()
                                .py_1()
                                .rounded_full()
                                .text_xs()
                                .cursor_pointer()
                                .when(show_translation, |el| {
                                    el.bg(white().opacity(0.18))
                                        .text_color(white())
                                        .font_semibold()
                                })
                                .when(!show_translation, |el| {
                                    el.text_color(white().opacity(0.55))
                                        .hover(|el| el.text_color(white().opacity(0.88)))
                                })
                                .on_click(move |_, _, cx| {
                                    st_tr.update(cx, |s, cx| s.toggle_lyric_translation(cx))
                                })
                                .child(t!("lyrics.toggle_translation").into_owned()),
                        )
                    })
                    .when(has_romaji, |b| {
                        b.child(
                            div()
                                .id("lyric-toggle-roma")
                                .px_2p5()
                                .py_1()
                                .rounded_full()
                                .text_xs()
                                .cursor_pointer()
                                .when(show_romaji, |el| {
                                    el.bg(white().opacity(0.18))
                                        .text_color(white())
                                        .font_semibold()
                                })
                                .when(!show_romaji, |el| {
                                    el.text_color(white().opacity(0.55))
                                        .hover(|el| el.text_color(white().opacity(0.88)))
                                })
                                .on_click(move |_, _, cx| {
                                    st_rm.update(cx, |s, cx| s.toggle_lyric_romaji(cx))
                                })
                                .child(t!("lyrics.toggle_romaji").into_owned()),
                        )
                    }),
            )
        })
        .child(
            h_flex()
                .p_1()
                .gap_0p5()
                .items_center()
                .rounded_full()
                .bg(white().opacity(0.08))
                .child(
                    div()
                        .id("lyric-offset-minus")
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .text_color(white().opacity(0.65))
                        .hover(|el| el.bg(white().opacity(0.12)).text_color(white()))
                        .on_click(move |_, _, cx| {
                            st_minus.update(cx, |s, cx| s.adjust_lyric_offset(-500, cx))
                        })
                        .child("−0.5s"),
                )
                .child(
                    div()
                        .id("lyric-offset-reset")
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .when(lyric_offset_ms != 0, |el| {
                            el.bg(white().opacity(0.18))
                                .text_color(white())
                                .font_semibold()
                        })
                        .when(lyric_offset_ms == 0, |el| {
                            el.text_color(white().opacity(0.5))
                        })
                        .on_click(move |_, _, cx| {
                            st_reset.update(cx, |s, cx| s.reset_lyric_offset(cx))
                        })
                        .child(offset_label),
                )
                .child(
                    div()
                        .id("lyric-offset-plus")
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .text_color(white().opacity(0.65))
                        .hover(|el| el.bg(white().opacity(0.12)).text_color(white()))
                        .on_click(move |_, _, cx| {
                            st_plus.update(cx, |s, cx| s.adjust_lyric_offset(500, cx))
                        })
                        .child("+0.5s"),
                ),
        )
}

/// Scrollable chapter list for tracks that provide titled sections (e.g. Bilibili 分段章节).
fn render_chapters_column(
    ink: Hsla,
    state: &Entity<AppState>,
    chapters: &[Chapter],
    active: Option<usize>,
    accent: Hsla,
) -> AnyElement {
    let mut rows: Vec<AnyElement> = Vec::with_capacity(chapters.len());
    for (i, ch) in chapters.iter().enumerate() {
        let is_active = Some(i) == active;
        let state = state.clone();
        let at = ch.start_ms;
        rows.push(
            h_flex()
                .id(("chapter", i))
                .items_center()
                .gap_3()
                .py_2p5()
                .px_3()
                .rounded_lg()
                .border_l_2()
                .border_color(if is_active {
                    accent
                } else {
                    transparent_black()
                })
                .when(is_active, |d| d.bg(ink.opacity(0.12)))
                .cursor_pointer()
                .hover(|s| s.bg(ink.opacity(if is_active { 0.16 } else { 0.06 })))
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| s.seek(Duration::from_millis(at), cx))
                })
                .child(
                    div()
                        .w(sz(24.))
                        .flex_none()
                        .text_xs()
                        .text_color(if is_active { accent } else { ink.opacity(0.4) })
                        .child(format!("{:02}", i + 1)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .when(is_active, |d| d.font_semibold())
                        .text_color(if is_active { ink } else { ink.opacity(0.82) })
                        .truncate()
                        .child(ch.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(ink.opacity(if is_active { 0.8 } else { 0.45 }))
                        .child(format_duration(at)),
                )
                .into_any_element(),
        );
    }
    div()
        .id("chapters-scroll")
        .size_full()
        .overflow_y_scroll()
        .child(v_flex().py_2().gap_1().children(rows))
        .into_any_element()
}

/// Render a single word/syllable of the active lyric line using GPUI's native
/// text shaping (`ShapedLine`) and `with_content_mask` pixel clipping.
///
/// Produces a smooth, jitter-free left-to-right feathered glow sweep and a
/// subtle upward float as each syllable is sung (Apple Music style).
fn render_word_sweep(
    ink: Hsla,
    raw_text: &str,
    progress: f32,
    font: &Font,
    font_size: Pixels,
    line_height: Pixels,
    window: &mut Window,
) -> AnyElement {
    let clean: SharedString = if raw_text.contains(['\r', '\n']) {
        raw_text.replace(['\r', '\n'], " ").into()
    } else {
        raw_text.to_string().into()
    };
    let len = clean.len();
    let make_run = |color: Hsla| TextRun {
        len,
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };

    let p = progress.clamp(0.0, 1.0);
    let base_line = window.text_system().shape_line(
        clean.clone(),
        font_size,
        &[make_run(ink.opacity(0.28))],
        None,
    );
    let width = base_line.width();
    let top_pad = sz(4.);
    let total_h = line_height + top_pad;
    // Ease-out gentle upward float as the syllable is sung.
    let lift_y = sz(2.5) * (1.0 - (1.0 - p).powi(3));

    if p <= 0.0 {
        return canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let origin = point(bounds.origin.x, bounds.origin.y + top_pad);
                let _ = base_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
            },
        )
        .w(width)
        .h(total_h)
        .flex_none()
        .into_any_element();
    }

    let lit_line =
        window
            .text_system()
            .shape_line(clean.clone(), font_size, &[make_run(ink)], None);

    if p >= 1.0 {
        return canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let origin = point(bounds.origin.x, bounds.origin.y + top_pad - lift_y);
                let _ = lit_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
            },
        )
        .w(width)
        .h(total_h)
        .flex_none()
        .into_any_element();
    }

    let mid1_line = window.text_system().shape_line(
        clean.clone(),
        font_size,
        &[make_run(ink.opacity(0.76))],
        None,
    );
    let mid2_line =
        window
            .text_system()
            .shape_line(clean, font_size, &[make_run(ink.opacity(0.48))], None);

    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let origin = point(bounds.origin.x, bounds.origin.y + top_pad - lift_y);
            // 1. Unsung dim base across the full word width.
            let _ = base_line.paint(origin, line_height, TextAlign::Left, None, window, cx);

            let w = bounds.size.width;
            let h = bounds.size.height;
            let sweep_x = w * p;
            let feather = (font_size * 0.45).min(w * 0.45);
            let step = feather * 0.5;

            // 2. Pure white sung portion: [0 .. sweep_x]
            if sweep_x > px(0.) {
                let mask = ContentMask {
                    bounds: Bounds {
                        origin: bounds.origin,
                        size: size(sweep_x, h),
                    },
                };
                window.with_content_mask(Some(mask), |window| {
                    let _ = lit_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                });
            }

            // 3. Soft feathered front edge band 1: [sweep_x .. sweep_x + step]
            let b1_end = (sweep_x + step).min(w);
            if b1_end > sweep_x {
                let mask = ContentMask {
                    bounds: Bounds {
                        origin: point(bounds.origin.x + sweep_x, bounds.origin.y),
                        size: size(b1_end - sweep_x, h),
                    },
                };
                window.with_content_mask(Some(mask), |window| {
                    let _ = mid1_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                });
            }

            // 4. Soft feathered front edge band 2: [sweep_x + step .. sweep_x + feather]
            let b2_end = (sweep_x + feather).min(w);
            if b2_end > b1_end {
                let mask = ContentMask {
                    bounds: Bounds {
                        origin: point(bounds.origin.x + b1_end, bounds.origin.y),
                        size: size(b2_end - b1_end, h),
                    },
                };
                window.with_content_mask(Some(mask), |window| {
                    let _ = mid2_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                });
            }
        },
    )
    .w(width)
    .h(total_h)
    .flex_none()
    .into_any_element()
}
