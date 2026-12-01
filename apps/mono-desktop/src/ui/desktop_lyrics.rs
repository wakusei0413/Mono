//! Floating transparent always-on-top desktop lyrics window.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_audio::PlaybackState;
use rust_i18n::t;

use super::MonoApp;
use super::lyrics::render_word_sweep;
use super::widgets::{lucide, own_icon};
use crate::assets::own;
use crate::state::AppState;

pub const LYRICS_BAR_WIDTH: f32 = 760.;
pub const LYRICS_BAR_HEIGHT: f32 = 136.;

/// Apply or remove Windows click-through (`WS_EX_TRANSPARENT | WS_EX_LAYERED`)
/// on a DirectComposition floating window.
#[cfg(target_os = "windows")]
pub(super) fn set_click_through(window: &Window, click_through: bool) {
    if let Some(hwnd) = super::win32_hwnd(window) {
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_EX_LAYERED,
            WS_EX_TRANSPARENT,
        };
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let next = if click_through {
                ex | WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0
            } else {
                ex & !(WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0)
            };
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next as isize);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub(super) fn set_click_through(_window: &Window, _click_through: bool) {}

pub struct DesktopLyricsWindow {
    state: Entity<AppState>,
    main: WeakEntity<MonoApp>,
    main_window: AnyWindowHandle,
    locked: Rc<Cell<bool>>,
    hovered: bool,
    track_id: Option<String>,
    clock_pos_ms: u64,
    clock_at: Instant,
    last_smooth_ms: u64,
    _subscriptions: Vec<Subscription>,
}

impl DesktopLyricsWindow {
    pub fn new(
        state: Entity<AppState>,
        main: WeakEntity<MonoApp>,
        main_window: AnyWindowHandle,
        locked: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        super::configure_floating_window(window);
        let sub = cx.observe_in(&state, window, |_, _, _, cx| cx.notify());
        Self {
            state,
            main,
            main_window,
            locked,
            hovered: false,
            track_id: None,
            clock_pos_ms: 0,
            clock_at: Instant::now(),
            last_smooth_ms: 0,
            _subscriptions: vec![sub],
        }
    }

    pub fn set_locked(&mut self, locked: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.locked.set(locked);
        if locked {
            self.hovered = false;
        }
        set_click_through(window, locked);
        cx.notify();
    }

    fn smooth_position_ms(&mut self, status_pos_ms: u64, playing: bool) -> u64 {
        if !playing {
            self.clock_pos_ms = status_pos_ms;
            self.clock_at = Instant::now();
            self.last_smooth_ms = status_pos_ms;
            return status_pos_ms;
        }
        let now = Instant::now();
        if status_pos_ms != self.clock_pos_ms {
            let backwards = status_pos_ms + 300 < self.last_smooth_ms;
            let jumped_ahead = status_pos_ms > self.last_smooth_ms + 400;
            self.clock_pos_ms = status_pos_ms;
            self.clock_at = now;
            if backwards || jumped_ahead {
                self.last_smooth_ms = status_pos_ms;
            }
        }
        let est = self
            .clock_pos_ms
            .saturating_add(now.duration_since(self.clock_at).as_millis() as u64);
        let smooth = est.max(self.last_smooth_ms);
        self.last_smooth_ms = smooth;
        smooth
    }

    fn show_main(&self, cx: &mut App) {
        let main = self.main.clone();
        let _ = self.main_window.update(cx, |_, window, cx| {
            let _ = main.update(cx, |app, cx| app.show_window(window, cx));
        });
    }

    fn lock_lyrics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_locked(true, window, cx);
        let main = self.main.clone();
        cx.defer(move |cx| {
            let _ = main.update(cx, |app, cx| app.on_desktop_lyrics_lock_changed(true, cx));
        });
    }
}

fn bar_btn(
    id: &'static str,
    icon: Icon,
    color: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .size(px(24.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(color)
        .hover(|s| s.bg(white().opacity(0.16)).text_color(white()))
        .on_click(on_click)
        .child(icon)
}

impl Render for DesktopLyricsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);

        let theme = cx.theme().clone();
        let state = self.state.clone();
        let s = self.state.read(cx);
        let track = s.current_track().cloned();
        let playing = s.status.state == PlaybackState::Playing;
        let status_pos_ms = s.status.position.as_millis() as u64;
        let lyrics = s.lyrics.clone();
        let show_sub = s.settings.desktop_lyrics_translation;
        let font_size_f = s.settings.desktop_lyrics_font_size.clamp(16.0, 36.0);

        let cur_id = track.as_ref().map(|t| t.id().to_string());
        if self.track_id != cur_id {
            self.track_id = cur_id;
            self.clock_pos_ms = status_pos_ms;
            self.clock_at = Instant::now();
            self.last_smooth_ms = status_pos_ms;
        }

        let smooth_ms = self.smooth_position_ms(status_pos_ms, playing);
        let has_words = lyrics.ready().is_some_and(|l| l.has_word_timing());
        let position_ms = smooth_ms + if has_words { 40 } else { 150 };
        if has_words && playing {
            window.request_animation_frame();
        }

        let active_idx = lyrics.ready().and_then(|l| l.line_at(position_ms));
        let active_line = active_idx.and_then(|i| lyrics.ready()?.lines.get(i));
        let next_line = active_idx
            .and_then(|i| lyrics.ready()?.lines.get(i + 1))
            .map(|l| l.text.as_str())
            .filter(|t| !t.trim().is_empty());

        let fs = px(font_size_f);
        let lh = px(font_size_f * 1.32);
        let sub_fs = px((font_size_f * 0.60).clamp(12.0, 20.0));
        let mut active_font = window.text_style().font();
        if !theme.font_family.is_empty() {
            active_font.family = theme.font_family.clone();
        }
        active_font.weight = FontWeight::BOLD;

        let main_line_el: AnyElement = match active_line {
            Some(line) if !line.words.is_empty() => h_flex()
                .flex_wrap()
                .justify_center()
                .items_end()
                .children(line.words.iter().map(|w| {
                    let progress = if position_ms <= w.time_ms {
                        0.0
                    } else if w.duration_ms == 0 || position_ms >= w.time_ms + w.duration_ms {
                        1.0
                    } else {
                        (position_ms - w.time_ms) as f32 / w.duration_ms as f32
                    };
                    render_word_sweep(&w.text, progress, &active_font, fs, lh, window)
                }))
                .into_any_element(),
            Some(line) if !line.text.trim().is_empty() => div()
                .w_full()
                .text_center()
                .text_size(fs)
                .line_height(lh)
                .font_weight(FontWeight::BOLD)
                .text_color(white())
                .truncate()
                .child(line.text.clone())
                .into_any_element(),
            _ => {
                let fallback = match &track {
                    Some(t) => {
                        let artist = t.artist_names();
                        if artist.is_empty() {
                            t.name.clone()
                        } else {
                            format!("{} · {artist}", t.name)
                        }
                    }
                    None => format!("Mono · {}", t!("desktop_lyrics.no_lyrics")),
                };
                div()
                    .w_full()
                    .text_center()
                    .text_size(px((font_size_f * 0.85).max(16.0)))
                    .line_height(lh)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(white().opacity(0.92))
                    .truncate()
                    .child(fallback)
                    .into_any_element()
            }
        };

        let sub_text: Option<(String, f32)> = if !show_sub {
            None
        } else if let Some(tr) = active_line
            .and_then(|l| l.translation.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            Some((tr.to_string(), 0.80))
        } else {
            next_line.map(|n| (n.to_string(), 0.50))
        };

        let locked = self.locked.get();
        let show_controls = !locked && self.hovered;
        let dim_icon = white().opacity(0.78);

        v_flex()
            .id("desktop-lyrics-root")
            .size_full()
            .p(px(4.))
            .font_family(theme.font_family.clone())
            .items_center()
            .justify_start()
            .when(!locked, |d| {
                d.on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if this.hovered != *hovered {
                        this.hovered = *hovered;
                        cx.notify();
                    }
                }))
            })
            // Fixed-height top toolbar slot so hovering never shifts the lyrics.
            .child(h_flex().h(px(30.)).items_center().justify_center().when(
                show_controls,
                |slot| {
                    slot.child(
                        h_flex()
                            .px(px(8.))
                            .py(px(2.))
                            .gap(px(2.))
                            .items_center()
                            .rounded_full()
                            .bg(hsla(0., 0., 0.06, 0.86))
                            .border_1()
                            .border_color(white().opacity(0.14))
                            .child(bar_btn(
                                "dl-prev",
                                own_icon(own::PREV).size(px(13.)),
                                dim_icon,
                                {
                                    let state = state.clone();
                                    move |_, _, cx| state.update(cx, |s, cx| s.previous(cx))
                                },
                            ))
                            .child(bar_btn(
                                "dl-play",
                                own_icon(if playing { own::PAUSE } else { own::PLAY })
                                    .size(px(13.)),
                                white(),
                                {
                                    let state = state.clone();
                                    move |_, _, cx| state.update(cx, |s, cx| s.toggle_play(cx))
                                },
                            ))
                            .child(bar_btn(
                                "dl-next",
                                own_icon(own::NEXT).size(px(13.)),
                                dim_icon,
                                {
                                    let state = state.clone();
                                    move |_, _, cx| state.update(cx, |s, cx| s.next(cx))
                                },
                            ))
                            .child(
                                div()
                                    .w(px(1.))
                                    .h(px(12.))
                                    .mx(px(3.))
                                    .bg(white().opacity(0.18)),
                            )
                            .child(bar_btn(
                                "dl-smaller",
                                lucide("minus").size(px(13.)),
                                dim_icon,
                                {
                                    let state = state.clone();
                                    move |_, _, cx| {
                                        state.update(cx, |s, cx| {
                                            s.adjust_desktop_lyrics_font_size(-2.0, cx)
                                        })
                                    }
                                },
                            ))
                            .child(bar_btn(
                                "dl-larger",
                                lucide("plus").size(px(13.)),
                                dim_icon,
                                {
                                    let state = state.clone();
                                    move |_, _, cx| {
                                        state.update(cx, |s, cx| {
                                            s.adjust_desktop_lyrics_font_size(2.0, cx)
                                        })
                                    }
                                },
                            ))
                            .child(bar_btn(
                                "dl-tr",
                                lucide("languages").size(px(13.)),
                                if show_sub { theme.primary } else { dim_icon },
                                {
                                    let state = state.clone();
                                    move |_, _, cx| {
                                        state.update(cx, |s, cx| {
                                            s.toggle_desktop_lyrics_translation(cx)
                                        })
                                    }
                                },
                            ))
                            .child(bar_btn(
                                "dl-lock",
                                lucide("lock").size(px(13.)),
                                dim_icon,
                                cx.listener(|this, _, window, cx| this.lock_lyrics(window, cx)),
                            ))
                            .child(bar_btn(
                                "dl-expand",
                                lucide("maximize-2").size(px(12.)),
                                dim_icon,
                                cx.listener(|this, _, _, cx| this.show_main(cx)),
                            ))
                            .child(bar_btn(
                                "dl-close",
                                lucide("x").size(px(13.)),
                                dim_icon,
                                |_, window, _| window.remove_window(),
                            )),
                    )
                },
            ))
            // Translucent floating lyric capsule: always readable over bright or dark apps.
            .child(
                v_flex()
                    .when(!locked, |d| d.window_control_area(WindowControlArea::Drag))
                    .max_w_full()
                    .mt(px(4.))
                    .px(px(22.))
                    .py(px(8.))
                    .gap(px(2.))
                    .items_center()
                    .rounded(px(14.))
                    .bg(hsla(0., 0., 0.05, if show_controls { 0.80 } else { 0.62 }))
                    .border_1()
                    .border_color(white().opacity(if show_controls { 0.16 } else { 0.08 }))
                    .child(main_line_el)
                    .when_some(sub_text, |d, (text, opacity)| {
                        d.child(
                            div()
                                .max_w_full()
                                .text_center()
                                .text_size(sub_fs)
                                .text_color(white().opacity(opacity))
                                .truncate()
                                .child(text),
                        )
                    }),
            )
    }
}
