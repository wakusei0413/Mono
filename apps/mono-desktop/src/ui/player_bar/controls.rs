use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::PlayMode;
use rust_i18n::t;

use super::super::MonoApp;
use super::super::widgets::{blend, lucide, own_icon, sz, zoom_inset};
use super::{
    BarMotion, BarPalette, TransportBtnSpec, transport_btn, wire_hover, wire_press_down,
    wire_press_up,
};
use crate::assets::own;
use crate::state::AppState;

pub(super) struct ControlsProps<'a> {
    pub(super) state: &'a Entity<AppState>,
    pub(super) palette: BarPalette,
    pub(super) motion_state: &'a Entity<Cell<BarMotion>>,
    pub(super) motion: BarMotion,
    pub(super) mode: PlayMode,
    pub(super) has_track: bool,
    pub(super) long_form: bool,
    pub(super) loading: bool,
    pub(super) playing: bool,
    pub(super) show_queue: bool,
}

/// Center section: dead-center transport controls.
pub(super) fn render_controls(
    app: &mut MonoApp,
    props: ControlsProps<'_>,
    window: &mut Window,
) -> Div {
    let pal = props.palette;
    let motion = props.motion;
    let motion_state = props.motion_state;
    let state = props.state;

    let mode_icon = match props.mode {
        PlayMode::RepeatAll => lucide("repeat"),
        PlayMode::RepeatOne => lucide("repeat-1"),
        PlayMode::Shuffle => lucide("shuffle"),
    };
    let mode_active = props.mode != PlayMode::RepeatAll;

    let play_hovered = motion.is_hovered("play");
    let play_pressed = motion.is_pressed("play");
    let play_target = if play_pressed {
        -1.0
    } else if play_hovered {
        1.0
    } else {
        0.0
    };
    let play_fg = blend(pal.primary_foreground, rgb(0x151719).into(), pal.p);
    let play_bg_hover = blend(pal.primary_hover, white().opacity(0.92), pal.p);
    let play_pressure = app.play_button_spring.sample(play_target, window);
    let hover_t = play_pressure.clamp(0., 1.);
    let press_t = (-play_pressure).clamp(0., 1.);
    let play_size =
        sz(44.) - zoom_inset(0.7, hover_t) * 2. + zoom_inset(1.5, press_t) * 2.;
    let pause_alpha = app
        .play_glyph_spring
        .sample(f32::from(props.playing), window)
        .clamp(0., 1.);

    h_flex()
        .flex_none()
        .justify_center()
        .gap_2()
        .items_center()
        .child(transport_btn(
            TransportBtnSpec {
                id: "mode",
                icon: mode_icon,
                icon_px: 16.,
                fg: if mode_active { pal.accent } else { pal.muted },
                hover_fg: if mode_active { pal.accent } else { pal.fg },
                active_bg: if mode_active {
                    pal.active_tint
                } else {
                    transparent_black()
                },
                hover_bg: pal.hover_pill,
                nudge_x: 0.,
                disabled: false,
                tooltip_text: props.mode.label().to_string(),
                motion_state,
                motion,
            },
            {
                let state = state.clone();
                move |_, _, cx| state.update(cx, |s, cx| s.cycle_mode(cx))
            },
        ))
        .when(props.long_form, |d| {
            d.child(
                Button::new("skip-back-15")
                    .ghost()
                    .small()
                    .rounded_full()
                    .text_color(pal.muted)
                    .label("−15s")
                    .disabled(!props.has_track)
                    .tooltip(t!("player.skip_back_15"))
                    .on_click({
                        let state = state.clone();
                        move |_, _, cx| state.update(cx, |s, cx| s.skip_by(-15, cx))
                    }),
            )
        })
        .child(transport_btn(
            TransportBtnSpec {
                id: "prev",
                icon: own_icon(own::PREV),
                icon_px: 17.,
                fg: pal.fg.opacity(0.90),
                hover_fg: pal.fg,
                active_bg: transparent_black(),
                hover_bg: pal.hover_pill,
                nudge_x: -2.0,
                disabled: !props.has_track,
                tooltip_text: t!("player.previous").to_string(),
                motion_state,
                motion,
            },
            {
                let state = state.clone();
                move |_, _, cx| state.update(cx, |s, cx| s.previous(cx))
            },
        ))
        // Fixed 48px slot keeps flanking controls steady while Play breathes.
        .child(
            div()
                .id("play")
                .relative()
                .size(sz(48.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(wire_hover(motion_state, "play"))
                .on_mouse_down(MouseButton::Left, wire_press_down(motion_state, "play"))
                .on_mouse_up(MouseButton::Left, wire_press_up(motion_state, "play"))
                .tooltip(|window, cx| {
                    Tooltip::new(t!("player.play_pause").to_string()).build(window, cx)
                })
                .on_click({
                    let state = state.clone();
                    move |_, _, cx| state.update(cx, |s, cx| s.toggle_play(cx))
                })
                .child(
                    div()
                        .rounded_full()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(play_fg)
                        .size(play_size)
                        .bg(blend(pal.accent, play_bg_hover, hover_t))
                        .shadow(vec![BoxShadow {
                            color: black().opacity(0.09 + 0.06 * hover_t),
                            offset: point(px(0.), sz(2.)),
                            blur_radius: sz(8. + 4. * hover_t),
                            spread_radius: sz(-2.),
                            inset: false,
                        }])
                        .when(props.loading, |d| {
                            d.child(Icon::new(IconName::LoaderCircle).size(sz(18.)))
                        })
                        .when(!props.loading && pause_alpha > 0., |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .opacity(pause_alpha)
                                    .child(own_icon(own::PAUSE).size(sz(18.))),
                            )
                        })
                        .when(!props.loading && pause_alpha < 1., |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .opacity(1. - pause_alpha)
                                    .child(own_icon(own::PLAY).size(sz(18.))),
                            )
                        }),
                ),
        )
        .child(transport_btn(
            TransportBtnSpec {
                id: "next",
                icon: own_icon(own::NEXT),
                icon_px: 17.,
                fg: pal.fg.opacity(0.90),
                hover_fg: pal.fg,
                active_bg: transparent_black(),
                hover_bg: pal.hover_pill,
                nudge_x: 2.0,
                disabled: !props.has_track,
                tooltip_text: t!("player.next").to_string(),
                motion_state,
                motion,
            },
            {
                let state = state.clone();
                move |_, _, cx| state.update(cx, |s, cx| s.next(cx))
            },
        ))
        .when(props.long_form, |d| {
            d.child(
                Button::new("skip-fwd-15")
                    .ghost()
                    .small()
                    .rounded_full()
                    .text_color(pal.muted)
                    .label("+15s")
                    .disabled(!props.has_track)
                    .tooltip(t!("player.skip_fwd_15"))
                    .on_click({
                        let state = state.clone();
                        move |_, _, cx| state.update(cx, |s, cx| s.skip_by(15, cx))
                    }),
            )
        })
        .child(transport_btn(
            TransportBtnSpec {
                id: "queue",
                icon: lucide("list-music"),
                icon_px: 16.,
                fg: if props.show_queue {
                    pal.accent
                } else {
                    pal.muted
                },
                hover_fg: if props.show_queue { pal.accent } else { pal.fg },
                active_bg: if props.show_queue {
                    pal.active_tint
                } else {
                    transparent_black()
                },
                hover_bg: pal.hover_pill,
                nudge_x: 0.,
                disabled: false,
                tooltip_text: t!("player.queue").to_string(),
                motion_state,
                motion,
            },
            {
                let state = state.clone();
                move |_, _, cx| state.update(cx, |s, cx| s.toggle_queue(cx))
            },
        ))
}
