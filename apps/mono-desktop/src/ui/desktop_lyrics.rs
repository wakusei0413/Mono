//! Floating transparent always-on-top desktop lyrics window.
//!
//! Renders background-free outlined lyrics directly onto a per-pixel
//! transparent DirectComposition window; hovering while unlocked reveals a
//! compact translucent drag frame and control bar.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_audio::PlaybackState;
use rust_i18n::t;

use super::MonoApp;
use super::widgets::{lucide, own_icon};
use crate::assets::own;
use crate::state::AppState;

pub const LYRICS_BAR_WIDTH: f32 = 760.;
pub const LYRICS_BAR_HEIGHT: f32 = 136.;

/// Mouse pass-through for the transparent parts of the window.
///
/// The window is much larger than the lyrics it shows. Only the lyrics panel
/// (text plus the hover toolbar) should take the mouse; everywhere else a
/// click must reach the window underneath, whatever app it belongs to. A
/// cross-process pass-through needs `WS_EX_LAYERED | WS_EX_TRANSPARENT`, and
/// a transparent window gets no mouse messages to notice the cursor coming
/// back, so a small watcher thread polls the cursor and toggles
/// `WS_EX_TRANSPARENT` as it enters / leaves the panel (always on when the
/// lyrics are locked).
///
/// The style is changed from that thread on purpose: `SetWindowLongPtrW`
/// sends messages to the window, and sending them from inside a GPUI update
/// re-enters GPUI's window procedure while the app is borrowed ("RefCell
/// already borrowed" while hit-testing). From another thread they are
/// delivered when the UI thread next pumps messages instead.
pub(super) struct PassThrough {
    /// Interactive panel in client pixels (physical): left, top, right, bottom.
    panel: parking_lot::Mutex<[i32; 4]>,
    locked: std::sync::atomic::AtomicBool,
    stop: std::sync::atomic::AtomicBool,
    #[cfg(target_os = "windows")]
    hwnd: isize,
}

/// Extra pixels around the panel that still count as "on the lyrics".
#[cfg(target_os = "windows")]
const PANEL_MARGIN: i32 = 6;

impl PassThrough {
    #[cfg(target_os = "windows")]
    fn start(window: &Window, locked: bool) -> std::sync::Arc<Self> {
        let hwnd = super::win32_hwnd(window).map_or(0, |h| h.0 as isize);
        let this = std::sync::Arc::new(Self {
            panel: parking_lot::Mutex::new([0; 4]),
            locked: std::sync::atomic::AtomicBool::new(locked),
            stop: std::sync::atomic::AtomicBool::new(false),
            hwnd,
        });
        if hwnd != 0 {
            let watcher = this.clone();
            let _ = std::thread::Builder::new()
                .name("mono-lyrics-hit".into())
                .spawn(move || watcher.run());
        }
        this
    }

    #[cfg(not(target_os = "windows"))]
    fn start(_window: &Window, locked: bool) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            panel: parking_lot::Mutex::new([0; 4]),
            locked: std::sync::atomic::AtomicBool::new(locked),
            stop: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn set_locked(&self, locked: bool) {
        self.locked
            .store(locked, std::sync::atomic::Ordering::Relaxed);
    }

    /// Record the panel bounds from layout (logical px, window client space).
    fn set_panel(&self, bounds: Bounds<Pixels>, scale: f32) {
        let r = [
            (bounds.left().as_f32() * scale).floor() as i32,
            (bounds.top().as_f32() * scale).floor() as i32,
            (bounds.right().as_f32() * scale).ceil() as i32,
            (bounds.bottom().as_f32() * scale).ceil() as i32,
        ];
        let mut panel = self.panel.lock();
        if *panel != r {
            log::debug!("desktop lyrics panel (client px): {r:?}");
            *panel = r;
        }
    }

    /// Whether the OS cursor is over the interactive panel. Never sends
    /// window messages, so it is safe to call while rendering.
    #[cfg(target_os = "windows")]
    fn cursor_on_panel(&self) -> bool {
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let [l, t, r, b] = *self.panel.lock();
        if r <= l || b <= t {
            return false;
        }
        unsafe {
            let mut cursor = POINT::default();
            if GetCursorPos(&mut cursor).is_err() {
                return false;
            }
            let mut origin = POINT::default();
            if !ClientToScreen(HWND(self.hwnd as *mut _), &mut origin).as_bool() {
                return false;
            }
            let (x, y) = (cursor.x - origin.x, cursor.y - origin.y);
            x >= l - PANEL_MARGIN
                && x < r + PANEL_MARGIN
                && y >= t - PANEL_MARGIN
                && y < b + PANEL_MARGIN
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn cursor_on_panel(&self) -> bool {
        true
    }

    #[cfg(target_os = "windows")]
    fn run(&self) {
        use std::sync::atomic::Ordering;
        use windows::Win32::Foundation::{COLORREF, HWND};
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, IsWindow, LWA_ALPHA, SetLayeredWindowAttributes,
            SetWindowLongPtrW, WS_EX_LAYERED, WS_EX_TRANSPARENT,
        };
        let hwnd = HWND(self.hwnd as *mut _);
        let legacy_win7 = crate::win7_compat::is_win7();
        let mut applied_win7_alpha = false;
        while !self.stop.load(Ordering::Relaxed) {
            if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                break;
            }
            // On Windows 7 without DirectComposition, DXGI 1.1 HWND swapchains
            // don't support per-pixel alpha; instead apply window-level `LWA_ALPHA`
            // translucency and only toggle `WS_EX_TRANSPARENT` when locked.
            let through = if legacy_win7 {
                self.locked.load(Ordering::Relaxed)
            } else {
                self.locked.load(Ordering::Relaxed) || !self.cursor_on_panel()
            };
            unsafe {
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                let want = if through {
                    ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0
                } else {
                    (ex | WS_EX_LAYERED.0) & !WS_EX_TRANSPARENT.0
                };
                if want != ex {
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want as isize);
                }
                if legacy_win7 && !applied_win7_alpha {
                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 215, LWA_ALPHA);
                    applied_win7_alpha = true;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    }
}

impl Drop for DesktopLyricsWindow {
    fn drop(&mut self) {
        self.pass
            .stop
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

pub struct DesktopLyricsWindow {
    state: Entity<AppState>,
    main: WeakEntity<MonoApp>,
    main_window: AnyWindowHandle,
    locked: Rc<Cell<bool>>,
    pass: std::sync::Arc<PassThrough>,
    hovered: bool,
    hover_watch: Option<Task<()>>,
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
        window.set_window_title("Mono Lyrics");
        window.on_window_should_close(cx, |window, _| {
            window.remove_window();
            false
        });
        let sub = cx.observe_in(&state, window, |_, _, _, cx| cx.notify());
        let pass = PassThrough::start(window, locked.get());
        Self {
            state,
            main,
            main_window,
            locked,
            pass,
            hovered: false,
            hover_watch: None,
            track_id: None,
            clock_pos_ms: 0,
            clock_at: Instant::now(),
            last_smooth_ms: 0,
            _subscriptions: vec![sub],
        }
    }

    fn clear_hover(&mut self) {
        self.hovered = false;
        self.hover_watch = None;
    }

    fn set_hovered(&mut self, hovered: bool, window: &mut Window, cx: &mut Context<Self>) {
        if hovered && self.pass.cursor_on_panel() {
            let changed = !self.hovered;
            self.hovered = true;
            if self.hover_watch.is_none() {
                self.hover_watch = Some(cx.spawn_in(window, async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(50))
                            .await;
                        let keep = this.update(cx, |this, cx| {
                            if !this.hovered || this.locked.get() || !this.pass.cursor_on_panel() {
                                this.clear_hover();
                                cx.notify();
                                false
                            } else {
                                true
                            }
                        });
                        if !matches!(keep, Ok(true)) {
                            break;
                        }
                    }
                }));
            }
            if changed {
                cx.notify();
            }
        } else if self.hovered {
            self.clear_hover();
            cx.notify();
        }
    }

    pub fn set_locked(&mut self, locked: bool, _window: &mut Window, cx: &mut Context<Self>) {
        self.locked.set(locked);
        if locked {
            self.clear_hover();
        }
        // The watcher thread applies the click-through style.
        self.pass.set_locked(locked);
        cx.notify();
    }

    fn smooth_position_ms(&mut self, status_pos_ms: u64, playing: bool, speed: f32) -> u64 {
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
        let extra =
            (now.duration_since(self.clock_at).as_secs_f64() * speed as f64 * 1000.0) as u64;
        let est = self.clock_pos_ms.saturating_add(extra);
        let smooth = est.max(self.last_smooth_ms);
        self.last_smooth_ms = smooth;
        smooth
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

/// Paint an 8-direction dark outline + soft drop shadow behind a shaped line so
/// background-free floating lyrics stay crisp over both light and dark apps.
fn paint_stroke_and_shadow(
    outline: &ShapedLine,
    shadow: &ShapedLine,
    origin: Point<Pixels>,
    line_height: Pixels,
    stroke: f32,
    window: &mut Window,
    cx: &mut App,
) {
    let diag = stroke * 0.72;
    let _ = shadow.paint(
        point(origin.x, origin.y + px(stroke * 1.45)),
        line_height,
        TextAlign::Left,
        None,
        window,
        cx,
    );
    for (dx, dy) in [
        (-stroke, 0.0),
        (stroke, 0.0),
        (0.0, -stroke),
        (0.0, stroke),
        (-diag, -diag),
        (diag, -diag),
        (-diag, diag),
        (diag, diag),
    ] {
        let _ = outline.paint(
            point(origin.x + px(dx), origin.y + px(dy)),
            line_height,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

fn clean_single_line(raw: &str) -> SharedString {
    if raw.contains(['\r', '\n']) {
        raw.replace(['\r', '\n'], " ").into()
    } else {
        raw.to_string().into()
    }
}

fn make_run(len: usize, font: &Font, color: Hsla) -> TextRun {
    TextRun {
        len,
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// Outlined single line of floating lyrics (LRC, translation, next line, or fallback).
fn render_outlined_line(
    raw_text: &str,
    font: &Font,
    font_size: Pixels,
    line_height: Pixels,
    fill_color: Hsla,
    stroke: f32,
    window: &mut Window,
) -> AnyElement {
    let clean = clean_single_line(raw_text);
    let len = clean.len();
    let outline = window.text_system().shape_line(
        clean.clone(),
        font_size,
        &[make_run(len, font, black().opacity(0.78))],
        None,
    );
    let shadow = window.text_system().shape_line(
        clean.clone(),
        font_size,
        &[make_run(len, font, black().opacity(0.45))],
        None,
    );
    let fill =
        window
            .text_system()
            .shape_line(clean, font_size, &[make_run(len, font, fill_color)], None);
    let pad = px(stroke + 2.0);
    let width = fill.width() + pad * 2.0;
    let total_h = line_height + pad * 2.0;

    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let origin = point(bounds.origin.x + pad, bounds.origin.y + pad);
            paint_stroke_and_shadow(&outline, &shadow, origin, line_height, stroke, window, cx);
            let _ = fill.paint(origin, line_height, TextAlign::Left, None, window, cx);
        },
    )
    .w(width)
    .max_w_full()
    .h(total_h)
    .overflow_hidden()
    .flex_none()
    .into_any_element()
}

/// Outlined word-by-word karaoke sweep for YRC/QRC lyrics on a transparent window.
#[allow(clippy::too_many_arguments)]
fn render_outlined_word_sweep(
    raw_text: &str,
    progress: f32,
    font: &Font,
    font_size: Pixels,
    line_height: Pixels,
    sung_color: Hsla,
    unsung_color: Hsla,
    window: &mut Window,
) -> AnyElement {
    let clean = clean_single_line(raw_text);
    let len = clean.len();
    let p = progress.clamp(0.0, 1.0);
    let stroke = (font_size.as_f32() * 0.06).clamp(1.2, 2.0);

    let outline = window.text_system().shape_line(
        clean.clone(),
        font_size,
        &[make_run(len, font, black().opacity(0.80))],
        None,
    );
    let shadow = window.text_system().shape_line(
        clean.clone(),
        font_size,
        &[make_run(len, font, black().opacity(0.45))],
        None,
    );
    let base_line = window.text_system().shape_line(
        clean.clone(),
        font_size,
        &[make_run(len, font, unsung_color)],
        None,
    );
    let width = base_line.width();
    let top_pad = px(4.0);
    let bot_pad = px(stroke + 2.0);
    let total_h = line_height + top_pad + bot_pad;
    let lift_y = px(2.0) * (1.0 - (1.0 - p).powi(3));

    if p <= 0.0 {
        return canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let origin = point(bounds.origin.x, bounds.origin.y + top_pad);
                paint_stroke_and_shadow(&outline, &shadow, origin, line_height, stroke, window, cx);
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
            .shape_line(clean, font_size, &[make_run(len, font, sung_color)], None);

    if p >= 1.0 {
        return canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let origin = point(bounds.origin.x, bounds.origin.y + top_pad - lift_y);
                paint_stroke_and_shadow(&outline, &shadow, origin, line_height, stroke, window, cx);
                let _ = lit_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
            },
        )
        .w(width)
        .h(total_h)
        .flex_none()
        .into_any_element();
    }

    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let origin = point(bounds.origin.x, bounds.origin.y + top_pad - lift_y);
            paint_stroke_and_shadow(&outline, &shadow, origin, line_height, stroke, window, cx);
            let _ = base_line.paint(origin, line_height, TextAlign::Left, None, window, cx);

            let sweep_x = bounds.size.width * p;
            if sweep_x > px(0.) {
                let mask = ContentMask {
                    bounds: Bounds {
                        origin: bounds.origin,
                        size: size(sweep_x, bounds.size.height),
                    },
                };
                window.with_content_mask(Some(mask), |window| {
                    let _ = lit_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                });
            }
        },
    )
    .w(width)
    .h(total_h)
    .flex_none()
    .into_any_element()
}

impl Render for DesktopLyricsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);

        let theme = cx.theme().clone();
        let state = self.state.clone();
        let s = self.state.read(cx);
        let track = s.current_track().cloned();
        let playing = s.status.state == PlaybackState::Playing;
        let speed = s.settings.speed;
        let status_pos_ms = s.status.position.as_millis() as u64;
        let lyric_offset_ms = s.lyric_offset_ms;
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

        let smooth_ms = self.smooth_position_ms(status_pos_ms, playing, speed);
        let has_words = lyrics.ready().is_some_and(|l| l.has_word_timing());
        let lead_ms = if has_words { 40 } else { 150 };
        let position_ms =
            (smooth_ms.saturating_add(lead_ms) as i64 + lyric_offset_ms).max(0) as u64;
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
        let lh = px(font_size_f * 1.30);
        let sub_fs_f = (font_size_f * 0.60).clamp(12.0, 20.0);
        let sub_fs = px(sub_fs_f);
        let sub_lh = px(sub_fs_f * 1.32);

        let mut active_font = window.text_style().font();
        if !theme.font_family.is_empty() {
            active_font.family = theme.font_family.clone();
        }
        active_font.weight = FontWeight::BOLD;

        let mut sub_font = active_font.clone();
        sub_font.weight = FontWeight::SEMIBOLD;

        let sung_color = Hsla {
            l: theme.primary.l.max(0.60),
            ..theme.primary
        };
        let main_stroke = (font_size_f * 0.06).clamp(1.2, 2.0);
        let sub_stroke = (sub_fs_f * 0.065).clamp(1.0, 1.4);

        let main_line_el: AnyElement = match active_line {
            Some(line) if !line.words.is_empty() => h_flex()
                .flex_wrap()
                .justify_center()
                .items_end()
                .px(px(4.))
                .children(line.words.iter().map(|w| {
                    let progress = if position_ms <= w.time_ms {
                        0.0
                    } else if w.duration_ms == 0 || position_ms >= w.time_ms + w.duration_ms {
                        1.0
                    } else {
                        (position_ms - w.time_ms) as f32 / w.duration_ms as f32
                    };
                    render_outlined_word_sweep(
                        &w.text,
                        progress,
                        &active_font,
                        fs,
                        lh,
                        sung_color,
                        white().opacity(0.96),
                        window,
                    )
                }))
                .into_any_element(),
            Some(line) if !line.text.trim().is_empty() => render_outlined_line(
                &line.text,
                &active_font,
                fs,
                lh,
                white(),
                main_stroke,
                window,
            ),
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
                render_outlined_line(
                    &fallback,
                    &active_font,
                    px((font_size_f * 0.85).max(16.0)),
                    lh,
                    white().opacity(0.95),
                    main_stroke,
                    window,
                )
            }
        };

        let sub_text: Option<(String, f32)> = if !show_sub {
            None
        } else if let Some(tr) = active_line
            .and_then(|l| l.translation.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            Some((tr.to_string(), 0.94))
        } else if let Some(rm) = active_line
            .and_then(|l| l.romaji.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            Some((rm.to_string(), 0.88))
        } else {
            next_line.map(|n| (n.to_string(), 0.78))
        };

        let locked = self.locked.get();
        // `WM_MOUSELEAVE` / `WM_NCMOUSELEAVE` refreshes the window without
        // firing element-level `on_hover(false)`, so clear hover immediately
        // whenever the OS cursor is no longer over this window.
        if self.hovered && (locked || !self.pass.cursor_on_panel()) {
            self.clear_hover();
        }
        let show_controls = !locked && self.hovered;
        let dim_icon = white().opacity(0.80);

        let legacy_win7 = crate::win7_compat::is_win7();
        v_flex()
            .size_full()
            .when(legacy_win7, |d| {
                d.bg(hsla(0., 0., 0.08, 1.0))
                    .border_1()
                    .border_color(white().opacity(0.14))
            })
            .p(px(4.))
            .font_family(theme.font_family.clone())
            .items_center()
            .justify_start()
            .child(
                v_flex()
                    .id("desktop-lyrics-panel")
                    .relative()
                    .max_w_full()
                    .items_center()
                    // Measure the panel: only this area takes the mouse.
                    .child({
                        let pass = self.pass.clone();
                        canvas(
                            move |bounds, window, _| pass.set_panel(bounds, window.scale_factor()),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                    })
                    .when(!locked, |d| {
                        d.on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                            this.set_hovered(*hovered, window, cx);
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
                                    .bg(hsla(0., 0., 0.06, 0.82))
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
                                            move |_, _, cx| {
                                                state.update(cx, |s, cx| s.toggle_play(cx))
                                            }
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
                                        cx.listener(|this, _, window, cx| {
                                            this.lock_lyrics(window, cx)
                                        }),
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
                    // Background-free lyrics when idle/locked; soft drag surface only on hover.
                    .child(
                        v_flex()
                            .when(!locked, |d| d.window_control_area(WindowControlArea::Drag))
                            .max_w_full()
                            .mt(px(4.))
                            .px(px(18.))
                            .py(px(6.))
                            .gap(px(1.))
                            .items_center()
                            .rounded(px(12.))
                            .when(show_controls, |d| {
                                d.bg(hsla(0., 0., 0.04, 0.44))
                                    .border_1()
                                    .border_color(white().opacity(0.12))
                            })
                            .child(main_line_el)
                            .when_some(sub_text, |d, (text, opacity)| {
                                d.child(render_outlined_line(
                                    &text,
                                    &sub_font,
                                    sub_fs,
                                    sub_lh,
                                    white().opacity(opacity),
                                    sub_stroke,
                                    window,
                                ))
                            }),
                    ),
            )
    }
}
