use std::cell::Cell;

use gpui_kit::base::slider::{Slider as BaseSlider, SliderIndicator, SliderTrack};
use gpui_kit::component::slider::SliderState;
use gpui_kit::component::{StyledExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::format_duration;
use rust_i18n::t;

use super::super::MonoApp;
use super::super::audio_controls::audio_controls;
use super::super::motion::SPRING_SILK;
use super::super::widgets::{blend, lucide, sz};
use super::{BarMotion, BarPalette, TransportBtnSpec, transport_btn, wire_hover};
use crate::state::AppState;

pub(super) struct ActionsProps<'a> {
    pub(super) app: &'a Entity<MonoApp>,
    pub(super) state: &'a Entity<AppState>,
    pub(super) volume_slider: &'a Entity<SliderState>,
    pub(super) volume_focus: &'a FocusHandle,
    pub(super) palette: BarPalette,
    pub(super) motion_state: &'a Entity<Cell<BarMotion>>,
    pub(super) motion: BarMotion,
    pub(super) volume: f32,
    pub(super) vol_fraction: f32,
    pub(super) pos_ms: u64,
    pub(super) dur_ms: u64,
}

/// Right section: calm timestamp, minimal audio capsule, cohesive pill volume bar.
pub(super) fn render_actions(props: ActionsProps<'_>, window: &mut Window, cx: &mut App) -> Div {
    let pal = props.palette;
    let volume_active = props.volume_focus.is_focused(window) || props.motion.is_hovered("volume");
    let volume_target = if volume_active { 1.0 } else { 0.0 };
    let volume_icon = match props.volume {
        v if v <= 0.001 => lucide("volume-x"),
        v if v < 0.5 => lucide("volume-1"),
        _ => lucide("volume-2"),
    };
    let vol_fraction = props.vol_fraction;

    h_flex()
        .flex_1()
        .min_w_0()
        .justify_end()
        .gap_2p5()
        .items_center()
        .child(
            h_flex()
                .flex_none()
                .items_center()
                .gap(sz(3.))
                .text_xs()
                .whitespace_nowrap()
                .child(
                    div()
                        .font_medium()
                        .text_color(pal.fg.opacity(0.78))
                        .child(format_duration(props.pos_ms)),
                )
                .child(div().text_color(pal.muted.opacity(0.5)).child("/"))
                .child(
                    div()
                        .text_color(pal.muted)
                        .child(format_duration(props.dur_ms)),
                ),
        )
        .child(audio_controls(
            props.app,
            props.state,
            pal.fg,
            pal.accent,
            pal.p,
            window,
            cx,
        ))
        .child(
            h_flex()
                .flex_none()
                .items_center()
                .gap_1()
                .child(transport_btn(
                    TransportBtnSpec {
                        id: "mute",
                        icon: volume_icon,
                        icon_px: 16.,
                        fg: pal.muted,
                        hover_fg: pal.fg,
                        active_bg: transparent_black(),
                        hover_bg: pal.hover_pill,
                        nudge_x: 0.,
                        disabled: false,
                        tooltip_text: t!("player.volume").to_string(),
                        motion_state: props.motion_state,
                        motion: props.motion,
                    },
                    {
                        let state = props.state.clone();
                        move |_, _, cx| {
                            state.update(cx, |s, cx| {
                                let v = if s.settings.volume > 0.0 { 0.0 } else { 0.8 };
                                s.set_volume(v, cx)
                            })
                        }
                    },
                ))
                .child(
                    // Cohesive minimal pill slider: clean 4px track at rest
                    // (no static protruding ball), smoothly blooms to 6px +
                    // crisp thumb on hover/drag.
                    div()
                        .id("player-volume")
                        .w(sz(80.))
                        .h(sz(24.))
                        .flex_none()
                        .on_hover(wire_hover(props.motion_state, "volume"))
                        .child(
                            BaseSlider::new(props.volume_slider)
                                .track_focus(props.volume_focus)
                                .accessibility_label(t!("player.volume").into_owned())
                                .size_full()
                                .child(
                                    SliderTrack::new(props.volume_slider)
                                        .size_full()
                                        .cursor_pointer()
                                        .child(
                                            SliderIndicator::new(props.volume_slider)
                                                .relative()
                                                .size_full()
                                                .flex()
                                                .items_center()
                                                .with_spring(
                                                    "player-volume-spring",
                                                    SpringAnimation::new(SPRING_SILK)
                                                        .to(volume_target)
                                                        .with_epsilon(0.004),
                                                    move |el, t| {
                                                        let c = t.clamp(0., 1.);
                                                        let rail_h = 4.0 + 1.5 * c;
                                                        let thumb_d = (11. * c).max(0.);
                                                        let fill_color = blend(
                                                            pal.fg.opacity(0.55),
                                                            pal.accent,
                                                            c,
                                                        );
                                                        el.child(
                                                            div()
                                                                .relative()
                                                                .w_full()
                                                                .h(sz(rail_h))
                                                                .rounded_full()
                                                                .bg(pal.rail_color)
                                                                .overflow_hidden()
                                                                .child(
                                                                    div()
                                                                        .h_full()
                                                                        .w(relative(vol_fraction))
                                                                        .rounded_full()
                                                                        .bg(fill_color),
                                                                ),
                                                        )
                                                        .when(thumb_d > 0.5, |d| {
                                                            d.child(
                                                                div()
                                                                    .absolute()
                                                                    .top(sz((24. - thumb_d) * 0.5))
                                                                    .left(relative(vol_fraction))
                                                                    .ml(sz(-thumb_d * 0.5))
                                                                    .size(sz(thumb_d))
                                                                    .rounded_full()
                                                                    .bg(pal.accent)
                                                                    .opacity(c)
                                                                    .shadow(vec![BoxShadow {
                                                                        color: black()
                                                                            .opacity(0.18 * c),
                                                                        offset: point(
                                                                            px(0.),
                                                                            sz(1.),
                                                                        ),
                                                                        blur_radius: sz(4.),
                                                                        spread_radius: px(0.),
                                                                        inset: false,
                                                                    }]),
                                                            )
                                                        })
                                                    },
                                                ),
                                        ),
                                ),
                        ),
                ),
        )
}
