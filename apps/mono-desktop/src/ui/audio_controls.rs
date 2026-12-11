//! The audio popover behind the quality capsule in the player bar.
//!
//! Built as a calm, restrained native settings list with genuine fluid motion:
//! - A single spring-gliding hover pill tracks the pointer continuously across
//!   rows (no abrupt 1-frame highlight blinking).
//! - Switching between Root and Quality / Sleep sub-views smoothly morphs the
//!   popover height (`SPRING_SILK`) while sliding content on osu!'s `OutQuint`.
//! - Segmented control (`响度均衡`) and switch (`均衡器`) glide with
//!   critically-damped springs.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Quality, ReplayGainMode, format_duration};
use rust_i18n::t;

use super::MonoApp;
use super::motion::{SPRING_GLIDE, SPRING_SILK, duration, out_quint};
use super::widgets::{blend, lucide, sz};
use crate::state::{AppState, SleepTimer};

const SPEEDS: [f32; 9] = [0.5, 0.75, 1., 1.25, 1.5, 1.75, 2., 2.5, 3.];
const TIMER_MINUTES: [u64; 5] = [15, 30, 45, 60, 90];
const PANEL_WIDTH: f32 = 304.;
const SEG_WIDTH: f32 = 44.;
const ROW_H: f32 = 36.;
const ROW_GAP: f32 = 2.;
const ROW_STEP: f32 = ROW_H + ROW_GAP;
const SUB_HEADER_H: f32 = 42.; // 32px header + 5px pb + 4px mb + 1px border
const TOOLS_H: f32 = 45.; // 6px mt + 8px pt + 1px border + 30px bar

/// Single source of truth for the crossfade presets. Both the player-bar
/// audio popover, the Signal Path dialog and the Settings page render these.
pub(super) const CROSSFADE_OPTIONS: [u32; 6] = [0, 2_000, 4_000, 6_000, 8_000, 12_000];

pub(super) fn format_sample_rate(hz: u32) -> String {
    if hz == 0 {
        return "-".into();
    }
    if hz.is_multiple_of(1000) {
        format!("{} kHz", hz / 1000)
    } else {
        format!("{:.1} kHz", hz as f64 / 1000.0)
    }
}

pub(super) fn format_crossfade_short(ms: u32) -> String {
    if ms == 0 {
        t!("signal_path.gapless_short").into_owned()
    } else if ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{:.1}s", ms as f32 / 1000.0)
    }
}

pub(super) fn replay_gain_mode_label(mode: ReplayGainMode) -> String {
    match mode {
        ReplayGainMode::Off => t!("common.off").into_owned(),
        ReplayGainMode::Track => t!("settings.rg_track").into_owned(),
        ReplayGainMode::Album => t!("settings.rg_album").into_owned(),
    }
}

pub(super) fn replay_gain_short_label(mode: ReplayGainMode) -> String {
    match mode {
        ReplayGainMode::Off => t!("signal_path.rg_short_off").into_owned(),
        ReplayGainMode::Track => t!("signal_path.rg_short_track").into_owned(),
        ReplayGainMode::Album => t!("signal_path.rg_short_album").into_owned(),
    }
}

pub(super) fn eq_preset_label(id: &str) -> String {
    match id {
        "flat" => t!("settings.eq_preset_flat").into_owned(),
        "harman" => t!("settings.eq_preset_harman").into_owned(),
        "vocal" => t!("settings.eq_preset_vocal").into_owned(),
        "bass" => t!("settings.eq_preset_bass").into_owned(),
        "acg" => t!("settings.eq_preset_acg").into_owned(),
        "classical" => t!("settings.eq_preset_classical").into_owned(),
        "late_night" => t!("settings.eq_preset_late_night").into_owned(),
        other => other.to_string(),
    }
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum View {
    Root,
    Quality,
    Sleep,
}

#[derive(Clone, Copy)]
struct NavState {
    view: View,
    /// 0 = initial open, +1 = forward into sub-view, -1 = back to root.
    dir: i8,
    seq: usize,
    hovered_row: Option<usize>,
    last_row: usize,
}

impl Default for NavState {
    fn default() -> Self {
        Self {
            view: View::Root,
            dir: 0,
            seq: 0,
            hovered_row: None,
            last_row: 0,
        }
    }
}

fn speed_label(speed: f32) -> String {
    if (speed * 2.).fract().abs() < 0.01 {
        format!("{speed:.1}×")
    } else {
        format!("{speed:.2}×")
    }
}

fn quality_detail_label(q: Quality) -> String {
    match q {
        Quality::Standard => t!("player.quality_standard").into_owned(),
        Quality::Higher => t!("player.quality_higher").into_owned(),
        Quality::Lossless => t!("player.quality_lossless").into_owned(),
        Quality::HiRes => t!("player.quality_hires").into_owned(),
    }
}

/// Restrained, hairline-bordered capsule trigger for the player bar.
/// Shows an accent dot only when an active modifier (non-1x speed / EQ / timer)
/// is running, keeping resting state calm and uncluttered.
#[derive(IntoElement)]
struct AudioCapsule {
    label: SharedString,
    fg: Hsla,
    modifier_dot: Option<Hsla>,
    emphasized: bool,
    immersive: f32,
    open: bool,
}

impl Selectable for AudioCapsule {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for AudioCapsule {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let hovered_state =
            window.use_keyed_state("audio-capsule-hover", cx, |_, _| Cell::new(false));
        let hovered = hovered_state.read(cx).get();
        let theme = cx.theme();
        let p = self.immersive;
        let open = self.open;
        let active_target = if open || hovered { 1.0 } else { 0.0 };

        let base_bg = blend(theme.foreground.opacity(0.045), white().opacity(0.08), p);
        let active_bg = blend(theme.foreground.opacity(0.09), white().opacity(0.16), p);
        let base_border = blend(theme.foreground.opacity(0.10), white().opacity(0.14), p);
        let active_border = blend(theme.foreground.opacity(0.18), white().opacity(0.28), p);
        let fg = self.fg;
        let dot = self.modifier_dot;
        let emphasized = self.emphasized;
        let label = self.label;

        let hover_cb = hovered_state.clone();
        div()
            .id("player-audio-capsule")
            .cursor_pointer()
            .on_hover(move |is_hovered, _, cx| {
                hover_cb.update(cx, |h, cx| {
                    if h.get() != *is_hovered {
                        h.set(*is_hovered);
                        cx.notify();
                    }
                });
            })
            .when(!open, |d| {
                d.tooltip(|window, cx| {
                    Tooltip::new(t!("player.audio_controls").to_string()).build(window, cx)
                })
            })
            .child(
                h_flex()
                    .h(sz(26.))
                    .px(sz(10.))
                    .gap(sz(6.))
                    .items_center()
                    .rounded_full()
                    .border_1()
                    .text_xs()
                    .whitespace_nowrap()
                    .when(emphasized || open, |d| d.font_medium())
                    .text_color(fg)
                    .when_some(dot, |d, color| {
                        d.child(div().size(sz(5.)).flex_none().rounded_full().bg(color))
                    })
                    .child(label)
                    .with_spring(
                        "audio-capsule-spring",
                        SpringAnimation::new(SPRING_SILK)
                            .to(active_target)
                            .with_epsilon(0.004),
                        move |el, t| {
                            let c = t.clamp(0., 1.);
                            el.bg(blend(base_bg, active_bg, c)).border_color(blend(
                                base_border,
                                active_border,
                                c,
                            ))
                        },
                    ),
            )
    }
}

pub(super) fn audio_controls(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    fg: Hsla,
    highlight: Hsla,
    immersive: f32,
    window: &mut Window,
    cx: &mut App,
) -> Popover {
    let nav_state = window.use_keyed_state("audio-view", cx, |_, _| Cell::new(NavState::default()));
    let s = state.read(cx);
    let official = s.on_official_player();
    let quality = s.stream_quality.unwrap_or(s.settings.quality);
    let speed_active = !official && (s.settings.speed - 1.).abs() >= 0.01;
    let eq_active = !official && s.settings.eq.enabled;
    let sleep_active = s.sleep != SleepTimer::Off;
    let label = if official || s.current_track().is_none() {
        t!("player.audio_controls").into_owned()
    } else {
        quality.label().into_owned()
    };
    let rate = s.status.signal_path.source_sample_rate.filter(|hz| *hz > 0);
    let label = match rate {
        Some(hz) if !official => format!("{label} · {}", format_sample_rate(hz)),
        _ => label,
    };
    let label = if speed_active {
        format!("{label} · {}", speed_label(s.settings.speed))
    } else {
        label
    };
    let modifier_dot = (speed_active || eq_active || sleep_active).then_some(highlight);

    let app = app.clone();
    let state = state.clone();
    let nav_on_change = nav_state.clone();
    let dark = immersive > 0.5;

    Popover::new("player-audio")
        .anchor(Anchor::BottomRight)
        .offset(sz(12.))
        .on_open_change(move |open, _, cx| {
            nav_on_change.update(cx, |n, cx| {
                let cur = n.get();
                if *open {
                    n.set(NavState {
                        view: View::Root,
                        dir: 0,
                        seq: cur.seq.wrapping_add(1),
                        hovered_row: None,
                        last_row: 0,
                    });
                } else {
                    n.set(NavState {
                        view: View::Root,
                        dir: 0,
                        seq: cur.seq,
                        hovered_row: None,
                        last_row: 0,
                    });
                }
                cx.notify();
            });
        })
        .when(dark, |p| {
            p.bg(hsla(220. / 360., 0.18, 0.09, 0.90))
                .text_color(white())
                .border_1()
                .border_color(white().opacity(0.13))
        })
        .trigger(AudioCapsule {
            label: label.into(),
            fg: if speed_active {
                highlight
            } else {
                fg.opacity(0.84)
            },
            modifier_dot,
            emphasized: speed_active,
            immersive,
            open: false,
        })
        .content(move |_, window, cx| audio_panel(&app, &state, &nav_state, dark, window, cx))
}

#[derive(Clone, Copy)]
struct Ink {
    strong: Hsla,
    mid: Hsla,
    hover: Hsla,
    fill: Hsla,
    seg_active: Hsla,
    track_off: Hsla,
    on: Hsla,
    on_fill: Hsla,
    rule: Hsla,
}

fn ink(dark: bool, cx: &App) -> Ink {
    if dark {
        Ink {
            strong: white(),
            mid: white().opacity(0.64),
            hover: white().opacity(0.08),
            fill: white().opacity(0.10),
            seg_active: white().opacity(0.20),
            track_off: white().opacity(0.20),
            on: white().opacity(0.92),
            on_fill: rgb(0x161a21).into(),
            rule: white().opacity(0.10),
        }
    } else {
        let theme = cx.theme();
        Ink {
            strong: theme.foreground,
            mid: theme.muted_foreground,
            hover: theme.foreground.opacity(0.055),
            fill: theme.foreground.opacity(0.06),
            seg_active: theme.background,
            track_off: theme.foreground.opacity(0.18),
            on: theme.primary,
            on_fill: theme.primary_foreground,
            rule: theme.border.opacity(0.85),
        }
    }
}

fn wire_row_hover(
    nav_state: &Entity<Cell<NavState>>,
    row: usize,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let nav_state = nav_state.clone();
    move |hovered: &bool, _, cx| {
        nav_state.update(cx, |n, cx| {
            let mut cur = n.get();
            let changed = if *hovered {
                let c = cur.hovered_row != Some(row);
                cur.hovered_row = Some(row);
                cur.last_row = row;
                c
            } else if cur.hovered_row == Some(row) {
                cur.hovered_row = None;
                true
            } else {
                false
            };
            if changed {
                n.set(cur);
                cx.notify();
            }
        });
    }
}

/// Fluid, continuous hover highlight pill behind list rows (osu! / Linear feel).
fn gliding_row_highlight(
    id: &'static str,
    nav: NavState,
    top_offset: f32,
    ink: Ink,
) -> impl IntoElement {
    let target_y = top_offset + nav.last_row as f32 * ROW_STEP;
    let alpha_target = if nav.hovered_row.is_some() { 1.0 } else { 0.0 };
    div()
        .absolute()
        .left_0()
        .right_0()
        .h(sz(ROW_H))
        .rounded(sz(8.))
        .child(
            div().size_full().rounded(sz(8.)).with_spring(
                SharedString::from(format!("{id}-a")),
                SpringAnimation::new(SPRING_GLIDE)
                    .to(alpha_target)
                    .with_epsilon(0.005),
                move |el, a| el.bg(ink.hover.opacity(ink.hover.a * a.clamp(0., 1.))),
            ),
        )
        .with_spring(
            SharedString::from(format!("{id}-y")),
            SpringAnimation::new(SPRING_SILK)
                .to(target_y)
                .with_epsilon(0.05),
            |el, y| el.top(sz(y)),
        )
}

#[allow(clippy::too_many_arguments)]
fn setting_row(
    id: impl Into<ElementId>,
    row_ix: usize,
    nav_state: &Entity<Cell<NavState>>,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    active: bool,
    ink: Ink,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .h(sz(ROW_H))
        .px_2p5()
        .rounded(sz(8.))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .cursor_pointer()
        .on_hover(wire_row_hover(nav_state, row_ix))
        .on_click(on_click)
        .child(
            div()
                .text_sm()
                .text_color(ink.strong)
                .whitespace_nowrap()
                .child(label.into()),
        )
        .child(
            h_flex()
                .flex_none()
                .items_center()
                .gap_1()
                .text_xs()
                .text_color(if active { ink.strong } else { ink.mid })
                .when(active, |d| d.font_medium())
                .child(value.into())
                .child(
                    Icon::new(IconName::ChevronRight)
                        .xsmall()
                        .text_color(ink.mid),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn stepper_row(
    id: &'static str,
    row_ix: usize,
    nav_state: &Entity<Cell<NavState>>,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    can_minus: bool,
    can_plus: bool,
    modified: bool,
    ink: Ink,
    on_minus: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_plus: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_reset: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let step = |suffix: &'static str, enabled: bool, on_click: ClickHandler| {
        div()
            .id(SharedString::from(format!("{id}-{suffix}")))
            .size(sz(24.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(ink.mid)
            .when(!enabled, |d| d.opacity(0.30))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(ink.fill).text_color(ink.strong))
                    .on_click(move |ev, window, cx| {
                        cx.stop_propagation();
                        on_click(ev, window, cx);
                    })
            })
            .child(
                Icon::new(if suffix == "minus" {
                    IconName::Minus
                } else {
                    IconName::Plus
                })
                .xsmall(),
            )
    };
    h_flex()
        .id(id)
        .w_full()
        .h(sz(ROW_H))
        .px_2p5()
        .rounded(sz(8.))
        .items_center()
        .justify_between()
        .gap_2()
        .on_hover(wire_row_hover(nav_state, row_ix))
        .child(
            div()
                .text_sm()
                .text_color(ink.strong)
                .whitespace_nowrap()
                .child(label.into()),
        )
        .child(
            h_flex()
                .flex_none()
                .items_center()
                .gap_0p5()
                .child(step("minus", can_minus, Box::new(on_minus)))
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-value")))
                        .min_w(sz(46.))
                        .h(sz(24.))
                        .px_1()
                        .rounded(sz(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .font_medium()
                        .text_color(if modified { ink.strong } else { ink.mid })
                        .when(modified, |d| {
                            d.bg(ink.fill)
                                .cursor_pointer()
                                .hover(|d| d.bg(ink.hover))
                                .on_click(move |ev, window, cx| {
                                    cx.stop_propagation();
                                    on_reset(ev, window, cx);
                                })
                        })
                        .child(value.into()),
                )
                .child(step("plus", can_plus, Box::new(on_plus))),
        )
}

fn switch_row(
    id: &'static str,
    row_ix: usize,
    nav_state: &Entity<Cell<NavState>>,
    label: impl Into<SharedString>,
    on: bool,
    ink: Ink,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let target = if on { 1.0 } else { 0.0 };
    div()
        .id(id)
        .w_full()
        .h(sz(ROW_H))
        .px_2p5()
        .rounded(sz(8.))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .cursor_pointer()
        .on_hover(wire_row_hover(nav_state, row_ix))
        .on_click(on_click)
        .child(
            div()
                .text_sm()
                .text_color(ink.strong)
                .whitespace_nowrap()
                .child(label.into()),
        )
        .child(
            div()
                .relative()
                .w(sz(34.))
                .h(sz(20.))
                .flex_none()
                .rounded_full()
                .with_spring(
                    SharedString::from(format!("{id}-spring")),
                    SpringAnimation::new(SPRING_SILK)
                        .to(target)
                        .with_epsilon(0.004),
                    move |track, t| {
                        let c = t.clamp(0., 1.);
                        let x = 3. + 14. * t;
                        track.bg(blend(ink.track_off, ink.on, c)).child(
                            div()
                                .absolute()
                                .top(sz(3.))
                                .left(sz(x))
                                .size(sz(14.))
                                .rounded_full()
                                .bg(blend(white(), ink.on_fill, c)),
                        )
                    },
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn choice_row(
    id: impl Into<ElementId>,
    row_ix: usize,
    nav_state: &Entity<Cell<NavState>>,
    label: impl Into<SharedString>,
    selected: bool,
    disabled: bool,
    ink: Ink,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .h(sz(ROW_H))
        .px_2p5()
        .rounded(sz(8.))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .when(disabled, |d| d.opacity(0.36))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .on_hover(wire_row_hover(nav_state, row_ix))
                .on_click(on_click)
        })
        .child(
            div()
                .text_sm()
                .text_color(if selected { ink.strong } else { ink.mid })
                .when(selected, |d| d.font_medium())
                .whitespace_nowrap()
                .child(label.into()),
        )
        .when(selected, |d| {
            d.child(Icon::new(IconName::Check).xsmall().text_color(ink.strong))
        })
}

fn view_header(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    status: Option<SharedString>,
    ink: Ink,
    on_back: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    div()
        .w_full()
        .h(sz(SUB_HEADER_H))
        .pb(sz(5.))
        .mb(sz(4.))
        .border_b_1()
        .border_color(ink.rule)
        .child(
            div()
                .id(id)
                .w_full()
                .h(sz(32.))
                .px_2()
                .rounded(sz(8.))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .cursor_pointer()
                .hover(|d| d.bg(ink.hover))
                .on_click(on_back)
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .font_medium()
                        .text_color(ink.strong)
                        .child(Icon::new(IconName::ChevronLeft).xsmall())
                        .child(title.into()),
                )
                .when_some(status, |d, text| {
                    d.child(div().text_xs().text_color(ink.mid).child(text))
                }),
        )
}

fn audio_panel(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    nav_state: &Entity<Cell<NavState>>,
    dark: bool,
    _window: &mut Window,
    cx: &mut Context<PopoverState>,
) -> AnyElement {
    let ink = ink(dark, cx);
    let (quality, speed, gain, sleep, eq_enabled, official, sleep_remaining, available) = {
        let s = state.read(cx);
        (
            s.settings.quality,
            s.settings.speed,
            s.settings.replay_gain_mode,
            s.sleep,
            s.settings.eq.enabled,
            s.on_official_player(),
            s.sleep_remaining(),
            s.track_qualities.clone(),
        )
    };
    let nav = nav_state.read(cx).get();
    let go = |target: View, dir: i8| {
        let nav_state = nav_state.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            nav_state.update(cx, |n, cx| {
                let cur = n.get();
                n.set(NavState {
                    view: target,
                    dir,
                    seq: cur.seq.wrapping_add(1),
                    hovered_row: None,
                    last_row: 0,
                });
                cx.notify();
            })
        }
    };

    let sleep_active = sleep != SleepTimer::Off;
    let sleep_value = match (sleep, sleep_remaining) {
        (SleepTimer::Off, _) => t!("sleep.off").into_owned(),
        (SleepTimer::AfterTrack, _) => t!("sleep.after_track").into_owned(),
        (SleepTimer::At(_), Some(left)) => format_duration(left.as_millis() as u64),
        (SleepTimer::At(_), None) => t!("sleep.title").into_owned(),
    };

    let target_height = match nav.view {
        View::Root => {
            let rows = if official { 1 } else { 5 };
            rows as f32 * ROW_H + (rows - 1) as f32 * ROW_GAP + TOOLS_H
        }
        View::Quality => {
            let rows = Quality::ALL.len();
            SUB_HEADER_H + rows as f32 * ROW_H + (rows - 1) as f32 * ROW_GAP
        }
        View::Sleep => {
            let rows = 2 + TIMER_MINUTES.len();
            SUB_HEADER_H + rows as f32 * ROW_H + (rows - 1) as f32 * ROW_GAP
        }
    };

    let content = match nav.view {
        View::Root => {
            let speed_ix = SPEEDS
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| (**a - speed).abs().total_cmp(&(**b - speed).abs()))
                .map(|(i, _)| i)
                .unwrap_or(2);
            let speed_modified = (speed - 1.).abs() >= 0.01;
            let gain_ix = ReplayGainMode::ALL
                .iter()
                .position(|m| *m == gain)
                .unwrap_or(0) as f32;
            let sleep_row_ix = if official { 0 } else { 4 };

            let mut list = v_flex().relative().w_full().gap(sz(ROW_GAP));
            if !official {
                list = list
                    .child(setting_row(
                        "audio-quality",
                        0,
                        nav_state,
                        t!("player.quality"),
                        quality.label(),
                        false,
                        ink,
                        go(View::Quality, 1),
                    ))
                    .child(stepper_row(
                        "audio-speed",
                        1,
                        nav_state,
                        t!("player.speed"),
                        speed_label(speed),
                        speed_ix > 0,
                        speed_ix + 1 < SPEEDS.len(),
                        speed_modified,
                        ink,
                        {
                            let state = state.clone();
                            move |_, _, cx| {
                                let next = SPEEDS[speed_ix.saturating_sub(1)];
                                state.update(cx, |s, cx| s.set_speed(next, cx));
                            }
                        },
                        {
                            let state = state.clone();
                            move |_, _, cx| {
                                let next = SPEEDS[(speed_ix + 1).min(SPEEDS.len() - 1)];
                                state.update(cx, |s, cx| s.set_speed(next, cx));
                            }
                        },
                        {
                            let state = state.clone();
                            move |_, _, cx| {
                                state.update(cx, |s, cx| s.set_speed(1.0, cx));
                            }
                        },
                    ))
                    .child(
                        h_flex()
                            .id("audio-rg-row")
                            .w_full()
                            .h(sz(ROW_H))
                            .px_2p5()
                            .rounded(sz(8.))
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .on_hover(wire_row_hover(nav_state, 2))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(ink.strong)
                                    .whitespace_nowrap()
                                    .child(t!("signal_path.stage_rg").into_owned()),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex_none()
                                    .p(sz(2.))
                                    .rounded(sz(7.))
                                    .bg(ink.fill)
                                    .child(
                                        div()
                                            .absolute()
                                            .top(sz(2.))
                                            .h(sz(22.))
                                            .w(sz(SEG_WIDTH))
                                            .rounded(sz(5.))
                                            .bg(ink.seg_active)
                                            .when(!dark, |d| d.shadow_xs())
                                            .with_spring(
                                                "audio-gain-slider",
                                                SpringAnimation::new(SPRING_SILK)
                                                    .to(gain_ix)
                                                    .with_epsilon(0.004),
                                                |pill, idx| pill.left(sz(2. + idx * SEG_WIDTH)),
                                            ),
                                    )
                                    .child(h_flex().relative().children(
                                        ReplayGainMode::ALL.into_iter().enumerate().map(
                                            |(i, mode)| {
                                                let state = state.clone();
                                                let active = gain == mode;
                                                div()
                                                    .id(("audio-gain", i))
                                                    .w(sz(SEG_WIDTH))
                                                    .h(sz(22.))
                                                    .rounded(sz(5.))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .whitespace_nowrap()
                                                    .when(active, |d| {
                                                        d.text_color(ink.strong).font_medium()
                                                    })
                                                    .when(!active, |d| {
                                                        d.text_color(ink.mid)
                                                            .hover(|d| d.text_color(ink.strong))
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        state.update(cx, |s, cx| {
                                                            s.set_replay_gain_mode(mode, cx)
                                                        })
                                                    })
                                                    .child(replay_gain_short_label(mode))
                                            },
                                        ),
                                    )),
                            ),
                    )
                    .child(switch_row(
                        "audio-eq",
                        3,
                        nav_state,
                        t!("player.equalizer"),
                        eq_enabled,
                        ink,
                        {
                            let state = state.clone();
                            move |_, _, cx| {
                                state.update(cx, |s, cx| s.set_eq_enabled(!eq_enabled, cx))
                            }
                        },
                    ));
            }
            list = list.child(setting_row(
                "audio-sleep",
                sleep_row_ix,
                nav_state,
                t!("sleep.title"),
                sleep_value,
                sleep_active,
                ink,
                go(View::Sleep, 1),
            ));

            let (mini_open, lyrics_open) = {
                let view = app.read(cx);
                (view.is_mini_open(), view.is_desktop_lyrics_open())
            };
            let tool_btn = |id: &'static str,
                            icon: &'static str,
                            label: SharedString,
                            active: bool,
                            on_click: ClickHandler| {
                div()
                    .id(id)
                    .h(sz(30.))
                    .px_2()
                    .rounded(sz(7.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .text_xs()
                    .whitespace_nowrap()
                    .when(active, |d| {
                        d.bg(ink.on).text_color(ink.on_fill).font_medium()
                    })
                    .when(!active, |d| {
                        d.text_color(ink.mid)
                            .hover(|d| d.bg(ink.hover).text_color(ink.strong))
                    })
                    .on_click(move |ev, window, cx| on_click(ev, window, cx))
                    .child(lucide(icon).size(sz(13.)))
                    .child(label)
            };
            let tools = h_flex()
                .w_full()
                .mt(sz(6.))
                .pt(sz(8.))
                .gap_1()
                .items_center()
                .border_t_1()
                .border_color(ink.rule)
                .child(tool_btn(
                    "audio-mini",
                    "picture-in-picture-2",
                    t!("mini.label").into_owned().into(),
                    mini_open,
                    Box::new({
                        let app = app.clone();
                        let panel = cx.entity();
                        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                            panel.update(cx, |p, cx| p.dismiss(window, cx));
                            app.update(cx, |this, cx| this.toggle_mini_player(cx));
                        }
                    }),
                ))
                .child(tool_btn(
                    "audio-desktop-lyrics",
                    "captions",
                    t!("desktop_lyrics.label").into_owned().into(),
                    lyrics_open,
                    Box::new({
                        let app = app.clone();
                        let panel = cx.entity();
                        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                            panel.update(cx, |p, cx| p.dismiss(window, cx));
                            app.update(cx, |this, cx| this.on_desktop_lyrics_bar_click(cx));
                        }
                    }),
                ))
                .child(div().flex_1())
                .when(!official, |d| {
                    d.child(tool_btn(
                        "audio-signal-path",
                        "activity",
                        t!("player.signal_path").into_owned().into(),
                        false,
                        Box::new({
                            let app = app.clone();
                            let panel = cx.entity();
                            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                                panel.update(cx, |p, cx| p.dismiss(window, cx));
                                app.update(cx, |this, cx| this.open_signal_path_dialog(window, cx));
                            }
                        }),
                    ))
                });

            v_flex()
                .w_full()
                .child(
                    div()
                        .relative()
                        .w_full()
                        .child(gliding_row_highlight("audio-root-hl", nav, 0., ink))
                        .child(list),
                )
                .child(tools)
        }
        View::Quality => {
            let list = v_flex().relative().w_full().gap(sz(ROW_GAP)).children(
                Quality::ALL.into_iter().enumerate().map(|(ix, q)| {
                    let state = state.clone();
                    let nav_state_cb = nav_state.clone();
                    choice_row(
                        ("audio-quality", q.rank() as usize),
                        ix,
                        nav_state,
                        quality_detail_label(q),
                        quality == q,
                        available.as_ref().is_some_and(|list| !list.contains(&q)),
                        ink,
                        move |_, _, cx| {
                            state.update(cx, |s, cx| s.set_quality(q, cx));
                            nav_state_cb.update(cx, |n, cx| {
                                let cur = n.get();
                                n.set(NavState {
                                    view: View::Root,
                                    dir: -1,
                                    seq: cur.seq.wrapping_add(1),
                                    hovered_row: None,
                                    last_row: 0,
                                });
                                cx.notify();
                            });
                        },
                    )
                }),
            );
            v_flex()
                .w_full()
                .child(view_header(
                    "audio-quality-back",
                    t!("player.quality"),
                    None,
                    ink,
                    go(View::Root, -1),
                ))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .child(gliding_row_highlight("audio-quality-hl", nav, 0., ink))
                        .child(list),
                )
        }
        View::Sleep => {
            let status = match (sleep, sleep_remaining) {
                (SleepTimer::At(_), Some(left)) => {
                    Some(format_duration(left.as_millis() as u64).into())
                }
                _ => None,
            };
            let timer = |id, row_ix, label, target: SleepTimer, selected| {
                let state = state.clone();
                let nav_state_cb = nav_state.clone();
                choice_row(
                    id,
                    row_ix,
                    nav_state,
                    label,
                    selected,
                    false,
                    ink,
                    move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_sleep_timer(target, cx));
                        nav_state_cb.update(cx, |n, cx| {
                            let cur = n.get();
                            n.set(NavState {
                                view: View::Root,
                                dir: -1,
                                seq: cur.seq.wrapping_add(1),
                                hovered_row: None,
                                last_row: 0,
                            });
                            cx.notify();
                        });
                    },
                )
            };
            let list = v_flex()
                .relative()
                .w_full()
                .gap(sz(ROW_GAP))
                .child(timer(
                    "audio-timer-off",
                    0,
                    t!("sleep.off"),
                    SleepTimer::Off,
                    sleep == SleepTimer::Off,
                ))
                .child(timer(
                    "audio-timer-end",
                    1,
                    t!("sleep.after_track"),
                    SleepTimer::AfterTrack,
                    sleep == SleepTimer::AfterTrack,
                ))
                .children(TIMER_MINUTES.into_iter().enumerate().map(|(ix, minutes)| {
                    let state = state.clone();
                    let nav_state_cb = nav_state.clone();
                    choice_row(
                        ("audio-timer-minutes", minutes as usize),
                        ix + 2,
                        nav_state,
                        t!("sleep.minutes", minutes = minutes),
                        false,
                        false,
                        ink,
                        move |_, _, cx| {
                            state.update(cx, |s, cx| {
                                s.set_sleep_timer(
                                    SleepTimer::At(
                                        Instant::now() + Duration::from_secs(minutes * 60),
                                    ),
                                    cx,
                                )
                            });
                            nav_state_cb.update(cx, |n, cx| {
                                let cur = n.get();
                                n.set(NavState {
                                    view: View::Root,
                                    dir: -1,
                                    seq: cur.seq.wrapping_add(1),
                                    hovered_row: None,
                                    last_row: 0,
                                });
                                cx.notify();
                            });
                        },
                    )
                }));
            v_flex()
                .w_full()
                .child(view_header(
                    "audio-sleep-back",
                    t!("sleep.title"),
                    status,
                    ink,
                    go(View::Root, -1),
                ))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .child(gliding_row_highlight("audio-sleep-hl", nav, 0., ink))
                        .child(list),
                )
        }
    };

    let dir = nav.dir;
    div()
        .relative()
        .w(sz(PANEL_WIDTH))
        .overflow_hidden()
        .child(content.relative().with_animation(
            ("audio-panel-nav", nav.seq),
            Animation::new(duration::LIST).with_easing(out_quint),
            move |el, t| {
                let rem = 1.0 - t;
                let opacity = super::motion::lerp(0.72, 1., t);
                match dir {
                    1 => el.left(sz(12. * rem)).opacity(opacity),
                    -1 => el.left(sz(-12. * rem)).opacity(opacity),
                    _ => el.top(sz(5. * rem)).opacity(opacity),
                }
            },
        ))
        .with_spring(
            "audio-panel-height",
            SpringAnimation::new(SPRING_SILK)
                .to(target_height)
                .with_epsilon(0.25),
            |el, h| el.h(sz(h)),
        )
        .into_any_element()
}
