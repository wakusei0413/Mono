//! Full-window "now playing" page with spring-scrolled lyrics.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::component::{IconName, StyledExt as _, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::MonoApp;
use super::player_bar::player_bar_height;
use super::widgets::{album_link, artist_links, cover, img_source, sz};
use crate::state::{AppState, Load, NowTab};
use crate::theme::MonoTheme;

const OPEN_DURATION: Duration = Duration::from_millis(420);
const CLOSE_DURATION: Duration = Duration::from_millis(320);
const BIG_COVER: f32 = 340.;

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

/// Opening / closing transition of the lyrics page.
pub struct LyricsAnim {
    start: Instant,
    opening: bool,
    open: Duration,
    close: Duration,
}

impl LyricsAnim {
    pub fn new(opening: bool) -> Self {
        Self {
            start: Instant::now(),
            opening,
            open: OPEN_DURATION,
            close: CLOSE_DURATION,
        }
    }

    /// Shorter timing for side drawers.
    pub fn drawer(opening: bool) -> Self {
        Self {
            start: Instant::now(),
            opening,
            open: Duration::from_millis(260),
            close: Duration::from_millis(200),
        }
    }

    /// `(visible fraction 0..=1, finished)`.
    pub fn progress(&self) -> (f32, bool) {
        let total = if self.opening { self.open } else { self.close };
        let t = (self.start.elapsed().as_secs_f32() / total.as_secs_f32()).min(1.0);
        // Ease-out quart: fast start, soft landing (Apple-like).
        let e = 1.0 - (1.0 - t).powi(4);
        let p = if self.opening { e } else { 1.0 - e };
        (p, t >= 1.0)
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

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
        let radius = lerp(6., 16., progress) * super::widgets::scale();
        Some(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .size(px(size))
                .rounded(px(radius))
                .overflow_hidden()
                .shadow_xl()
                // Small thumbnail is already cached (player bar); the large one
                // fades in on top as soon as it is available.
                .child(
                    img(img_source(&url, 52. * super::widgets::scale()))
                        .absolute()
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
                .child(
                    img(img_source(&url, BIG_COVER * super::widgets::scale()))
                        .absolute()
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_lyrics(
        &mut self,
        progress: f32,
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
        let tab = s.now_tab;
        let supports_comments = s
            .provider_caps(track.key.provider)
            .has(mono_core::Capability::Comments);
        let active_tab = if supports_comments {
            tab
        } else {
            NowTab::Lyrics
        };
        let comment_total = s.comments.ready().map(|c| c.total);

        if self.lyrics.track_id.as_deref() != Some(track.id()) {
            self.lyrics.track_id = Some(track.id().to_string());
            self.lyrics.user_scrolled_at = None;
            self.lyrics.last_set = None;
            self.lyrics.handle.set_offset(point(sz(0.), sz(0.)));
        }

        let active = lyrics.ready().and_then(|l| l.line_at(position_ms));
        if active_tab == NowTab::Lyrics && lyrics.ready().is_some_and(|l| !l.is_empty()) {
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
        // Slides up from the bottom edge.
        // Full window: the player bar turns transparent on top of it.
        let page_h = window.viewport_size().height;
        let offset = page_h * (1.0 - progress);
        let in_flight = self.lyrics_anim.is_some();
        let cover_cell = self.lyrics_cover_bounds.clone();
        let page = div()
            .id("lyrics-page")
            .absolute()
            .top(offset)
            .left_0()
            .right_0()
            .h(page_h)
            .overflow_hidden()
            .bg(rgb(0x1f2326))
            .occlude()
            // Ambient backdrop: a tiny thumbnail upscaled is naturally blurred,
            // so we get the "flowing color" look without any blur pass.
            .when_some(backdrop.clone(), |d, url| {
                d.child(
                    img(img_source(&url, 8.))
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
                    .pb(player_bar_height())
                    .px_16()
                    .gap_16()
                    // Left: artwork
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .relative()
                                    .rounded(sz(16.))
                                    .shadow_2xl()
                                    .when(in_flight, |d| d.opacity(0.))
                                    .child(cover(track.album.cover_url.as_deref(), BIG_COVER, cx))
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
                            ),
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
                            // Title -> album, each artist -> artist page, album -> album.
                            .child(
                                album_link(
                                    &state,
                                    &track,
                                    "np-title",
                                    track.name.clone(),
                                    white().opacity(0.8),
                                )
                                .text_2xl()
                                .font_bold(),
                            )
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap_1()
                                    .text_sm()
                                    .text_color(white().opacity(0.65))
                                    .child(artist_links(
                                        &state,
                                        &track,
                                        white().opacity(0.65),
                                        white(),
                                    ))
                                    .child(div().flex_none().child("·"))
                                    .child(album_link(
                                        &state,
                                        &track,
                                        "np-album",
                                        track.album.name.clone(),
                                        white(),
                                    )),
                            )
                            .when(supports_comments, |d| {
                                d.child(now_tabs(&state, active_tab, comment_total))
                            })
                            .child(div().flex_1().min_h_0().mt_2().child(match active_tab {
                                NowTab::Lyrics => lines,
                                NowTab::Comments => self.render_comments_column(cx),
                            })),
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

/// 歌词 | 评论 segmented control on the now-playing page.
fn now_tabs(state: &Entity<AppState>, current: NowTab, comments: Option<u64>) -> impl IntoElement {
    let tab = |id: &'static str, t: NowTab, label: String| {
        let state = state.clone();
        let active = t == current;
        div()
            .id(id)
            .px_4()
            .py_1p5()
            .rounded_full()
            .text_sm()
            .cursor_pointer()
            .when(active, |d| {
                d.bg(white().opacity(0.18))
                    .text_color(white())
                    .font_semibold()
            })
            .when(!active, |d| {
                d.text_color(white().opacity(0.6))
                    .hover(|d| d.text_color(white().opacity(0.9)))
            })
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_now_tab(t, cx)))
            .child(label)
    };
    h_flex()
        .mt_4()
        .p_1()
        .gap_1()
        .w_auto()
        .self_start()
        .rounded_full()
        .bg(white().opacity(0.08))
        .child(tab("tab-lyrics", NowTab::Lyrics, "歌词".into()))
        .child(tab(
            "tab-comments",
            NowTab::Comments,
            match comments {
                Some(n) => format!("评论 {}", super::comments::group_digits(n)),
                None => "评论".into(),
            },
        ))
}
