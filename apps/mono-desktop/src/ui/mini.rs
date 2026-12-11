//! Floating always-on-top mini player window.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_audio::PlaybackState;
use mono_core::{Capability, format_duration};
use rust_i18n::t;

use super::MonoApp;
use super::widgets::{cover, lucide, own_icon};
use crate::assets::own;
use crate::image_cache::LruImageCache;
use crate::state::AppState;

pub const MINI_WIDTH: f32 = 368.;
pub const MINI_HEIGHT: f32 = 124.;

pub struct MiniWindow {
    state: Entity<AppState>,
    image_cache: Entity<LruImageCache>,
    main: WeakEntity<MonoApp>,
    main_window: AnyWindowHandle,
    lyrics_open: Rc<Cell<bool>>,
    bar_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl MiniWindow {
    pub fn new(
        state: Entity<AppState>,
        image_cache: Entity<LruImageCache>,
        main: WeakEntity<MonoApp>,
        main_window: AnyWindowHandle,
        lyrics_open: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        super::configure_floating_window(window);
        window.set_window_title("Mono Mini");
        window.on_window_should_close(cx, |window, _| {
            window.remove_window();
            false
        });
        let focus = cx.focus_handle();
        let sub = cx.observe_in(&state, window, |_, _, _, cx| cx.notify());
        Self {
            state,
            image_cache,
            main,
            main_window,
            lyrics_open,
            bar_bounds: Rc::new(Cell::new(None)),
            focus,
            _subscriptions: vec![sub],
        }
    }

    fn show_main(&self, cx: &mut App) {
        let main = self.main.clone();
        let main_window = self.main_window;
        cx.spawn(async move |cx| {
            cx.update(|cx| {
                let _ = main_window.update(cx, |_, window, cx| {
                    let _ = main.update(cx, |app, cx| app.show_window(window, cx));
                });
            });
        })
        .detach();
    }

    fn toggle_desktop_lyrics(&self, cx: &mut App) {
        let _ = self
            .main
            .update(cx, |app, cx| app.toggle_desktop_lyrics(cx));
    }
}

fn mini_btn(
    id: &'static str,
    icon: Icon,
    color: Hsla,
    hover_bg: Hsla,
    size_px: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div().occlude().child(
        div()
            .id(id)
            .size(px(size_px))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(color)
            .hover(move |s| s.bg(hover_bg))
            .on_click(on_click)
            .child(icon),
    )
}

impl Render for MiniWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);

        let theme = cx.theme().clone();
        let state = self.state.clone();
        let s = self.state.read(cx);
        let track = s.current_track().cloned();
        let playing = s.status.state == PlaybackState::Playing;
        let pos_ms = s.status.position.as_millis() as u64;
        let dur_ms = s.status.duration.as_millis() as u64;
        let expired_progress = s.expired_progress_fraction();
        let ratio = if dur_ms > 0 {
            (pos_ms as f32 / dur_ms as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let can_like = track
            .as_ref()
            .is_some_and(|t| s.provider_caps(t.key.provider).has(Capability::Like));
        let liked = track.as_ref().is_some_and(|t| s.is_liked(t));
        let lyric_line = s
            .lyrics
            .ready()
            .and_then(|l| l.line_at(pos_ms + 150).map(|i| l.lines[i].text.clone()))
            .filter(|t| !t.trim().is_empty());

        let title = track
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| t!("tray.nothing_playing").into_owned());
        let subtitle = if playing {
            lyric_line
                .or_else(|| track.as_ref().map(|t| t.artist_names()))
                .unwrap_or_default()
        } else {
            track.as_ref().map(|t| t.artist_names()).unwrap_or_default()
        };
        let cover_url = track.as_ref().and_then(|t| t.album.cover_url.clone());
        let lyrics_active = self.lyrics_open.get();

        let legacy_win7 = crate::win7_compat::is_win7();
        let card_bg = if legacy_win7 {
            theme.popover
        } else {
            theme.popover.opacity(0.96)
        };
        let hover_bg = theme.secondary_hover;
        let muted_fg = theme.muted_foreground;
        let bar_bounds = self.bar_bounds.clone();
        let bar_bounds_click = self.bar_bounds.clone();

        div()
            .size_full()
            .when(!legacy_win7, |d| d.p(px(6.)))
            .font_family(theme.font_family.clone())
            .text_color(theme.foreground)
            .image_cache(self.image_cache.clone())
            .track_focus(&self.focus)
            .key_context("MiniWindow")
            .on_key_down({
                let state = state.clone();
                move |ev, window, cx| match ev.keystroke.key.as_str() {
                    "space" => state.update(cx, |s, cx| s.toggle_play(cx)),
                    "escape" => window.remove_window(),
                    _ => {}
                }
            })
            .child(
                v_flex()
                    .size_full()
                    .when(!legacy_win7, |d| d.rounded(px(14.)).shadow_lg())
                    .bg(card_bg)
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .px(px(12.))
                            .pt(px(10.))
                            .pb(px(6.))
                            .gap(px(12.))
                            .items_center()
                            .child(
                                div()
                                    .id("mini-cover")
                                    .occlude()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_main(cx);
                                    }))
                                    .child(cover(cover_url.as_deref(), 76., cx)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .justify_between()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_sm()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .truncate()
                                                    .child(title),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_none()
                                                    .gap(px(2.))
                                                    .items_center()
                                                    .child(mini_btn(
                                                        "mini-lyrics",
                                                        lucide("captions").size(px(14.)),
                                                        if lyrics_active {
                                                            theme.primary
                                                        } else {
                                                            muted_fg
                                                        },
                                                        hover_bg,
                                                        22.,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.toggle_desktop_lyrics(cx);
                                                            cx.notify();
                                                        }),
                                                    ))
                                                    .child(mini_btn(
                                                        "mini-expand",
                                                        lucide("maximize-2").size(px(13.)),
                                                        muted_fg,
                                                        hover_bg,
                                                        22.,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.show_main(cx);
                                                        }),
                                                    ))
                                                    .child(mini_btn(
                                                        "mini-close",
                                                        lucide("x").size(px(14.)),
                                                        muted_fg,
                                                        hover_bg,
                                                        22.,
                                                        |_, window, _| window.remove_window(),
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .text_xs()
                                            .text_color(muted_fg)
                                            .truncate()
                                            .child(subtitle),
                                    )
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .mt(px(2.))
                                            .child(
                                                h_flex()
                                                    .gap(px(4.))
                                                    .items_center()
                                                    .when(can_like, |row| {
                                                        let state = state.clone();
                                                        let track = track.clone();
                                                        let heart = if liked {
                                                            own_icon(own::HEART_FILL).size(px(14.))
                                                        } else {
                                                            Icon::new(IconName::Heart).size(px(14.))
                                                        };
                                                        row.child(mini_btn(
                                                            "mini-like",
                                                            heart,
                                                            if liked {
                                                                theme.primary
                                                            } else {
                                                                muted_fg
                                                            },
                                                            hover_bg,
                                                            26.,
                                                            move |_, _, cx| {
                                                                if let Some(t) = track.as_ref() {
                                                                    state.update(cx, |s, cx| {
                                                                        s.toggle_like(t, cx)
                                                                    });
                                                                }
                                                            },
                                                        ))
                                                    })
                                                    .child(mini_btn(
                                                        "mini-prev",
                                                        own_icon(own::PREV).size(px(15.)),
                                                        theme.foreground,
                                                        hover_bg,
                                                        26.,
                                                        {
                                                            let state = state.clone();
                                                            move |_, _, cx| {
                                                                state.update(cx, |s, cx| {
                                                                    s.previous(cx)
                                                                })
                                                            }
                                                        },
                                                    ))
                                                    .child(
                                                        div().occlude().child(
                                                            div()
                                                                .id("mini-play")
                                                                .size(px(28.))
                                                                .rounded_full()
                                                                .bg(theme.primary)
                                                                .text_color(
                                                                    theme.primary_foreground,
                                                                )
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .cursor_pointer()
                                                                .hover(|s| s.opacity(0.9))
                                                                .on_click({
                                                                    let state = state.clone();
                                                                    move |_, _, cx| {
                                                                        state.update(cx, |s, cx| {
                                                                            s.toggle_play(cx)
                                                                        })
                                                                    }
                                                                })
                                                                .child(
                                                                    own_icon(if playing {
                                                                        own::PAUSE
                                                                    } else {
                                                                        own::PLAY
                                                                    })
                                                                    .size(px(13.)),
                                                                ),
                                                        ),
                                                    )
                                                    .child(mini_btn(
                                                        "mini-next",
                                                        own_icon(own::NEXT).size(px(15.)),
                                                        theme.foreground,
                                                        hover_bg,
                                                        26.,
                                                        {
                                                            let state = state.clone();
                                                            move |_, _, cx| {
                                                                state.update(cx, |s, cx| s.next(cx))
                                                            }
                                                        },
                                                    )),
                                            )
                                            .child(div().text_xs().text_color(muted_fg).child(
                                                format!(
                                                    "{} / {}",
                                                    format_duration(pos_ms),
                                                    format_duration(dur_ms)
                                                ),
                                            )),
                                    ),
                            ),
                    )
                    // Clickable slim progress bar along the bottom edge.
                    .child(
                        div()
                            .id("mini-progress")
                            .occlude()
                            .relative()
                            .w_full()
                            .h(px(12.))
                            .px(px(12.))
                            .pb(px(6.))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, {
                                let state = state.clone();
                                move |ev, _, cx| {
                                    let Some(b) = bar_bounds_click.get() else {
                                        return;
                                    };
                                    let w = b.size.width.as_f32();
                                    if w <= 1.0 {
                                        return;
                                    }
                                    let r =
                                        ((ev.position.x - b.origin.x).as_f32() / w).clamp(0.0, 1.0);
                                    state.update(cx, |s, cx| {
                                        let to = s.status.duration.mul_f32(r);
                                        s.seek(to, cx);
                                    });
                                }
                            })
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(4.))
                                    .rounded_full()
                                    .bg(theme.border)
                                    .overflow_hidden()
                                    .child(
                                        canvas(
                                            move |bounds, _, _| bar_bounds.set(Some(bounds)),
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(ratio))
                                            .rounded_full()
                                            .bg(theme.primary),
                                    )
                                    .children(expired_progress.map(|left| {
                                        div()
                                            .absolute()
                                            .top_0()
                                            .left(relative(left))
                                            .ml(px(-1.))
                                            .w(px(2.))
                                            .h_full()
                                            .bg(muted_fg)
                                    })),
                            ),
                    ),
            )
    }
}
