use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::slider::{Slider as BaseSlider, SliderIndicator, SliderTrack};
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::slider::SliderState;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Chapter, format_duration};

use super::super::motion::{SPRING_GLIDE, SPRING_SILK};
use super::super::widgets::{blend, sz, zoom_inset};
use super::{BarMotion, BarPalette, wire_hover};

pub(super) struct ProgressProps<'a> {
    pub(super) progress_slider: &'a Entity<SliderState>,
    pub(super) progress_focus: &'a FocusHandle,
    pub(super) progress_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) motion_state: &'a Entity<Cell<BarMotion>>,
    pub(super) motion: BarMotion,
    pub(super) palette: BarPalette,
    pub(super) seeking: bool,
    pub(super) has_track: bool,
    pub(super) fraction: f32,
    pub(super) pos_ms: u64,
    pub(super) dur_ms: u64,
    pub(super) chapters: Vec<Chapter>,
    pub(super) chorus_ms: Vec<u64>,
    pub(super) lyric_offset: i64,
    pub(super) expired_progress: Option<f32>,
    pub(super) progress_active: bool,
    pub(super) seek_label: String,
}

/// Overlaid top progress rail: flush at y = 0..2px (expands downward
/// to 4px on hover without shifting the bar's vertical balance), with
/// chapter ticks, chorus dots, expired marker, and cursor-following scrub pill.
pub(super) fn render_progress(props: ProgressProps<'_>) -> Stateful<Div> {
    let ProgressProps {
        progress_slider,
        progress_focus,
        progress_bounds,
        motion_state,
        motion,
        palette: pal,
        seeking,
        has_track,
        fraction,
        pos_ms,
        dur_ms,
        chapters,
        chorus_ms,
        lyric_offset,
        expired_progress,
        progress_active,
        seek_label,
    } = props;

    let progress_target = if has_track && progress_active {
        1.0
    } else {
        0.0
    };

    // Cursor-following scrub preview (glides smoothly along the top edge).
    let scrub_ratio = if seeking {
        Some(fraction)
    } else {
        motion.scrub_ratio
    };
    let scrub_visible = has_track && dur_ms > 0 && scrub_ratio.is_some();
    let preview_ratio = scrub_ratio.unwrap_or(fraction);
    let preview_ms = (dur_ms as f64 * preview_ratio as f64).round() as u64;
    let preview_bg = blend(rgb(0x181b20).into(), hsla(0., 0., 1., 0.94), pal.p);
    let preview_fg = blend(white(), rgb(0x161a21).into(), pal.p);

    let bounds_measure = progress_bounds.clone();
    let bounds_move = progress_bounds;
    let motion_move = motion_state.clone();

    div()
        .id("player-progress")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(sz(12.))
        .on_hover(wire_hover(motion_state, "progress"))
        .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
            let Some(b) = bounds_move.get() else {
                return;
            };
            if b.size.width <= px(0.) {
                return;
            }
            let r = ((ev.position.x - b.origin.x) / b.size.width).clamp(0., 1.);
            motion_move.update(cx, |m, cx| {
                let mut cur = m.get();
                if cur.scrub_ratio.is_none_or(|old| (old - r).abs() > 0.001) {
                    cur.scrub_ratio = Some(r);
                    m.set(cur);
                    cx.notify();
                }
            });
        })
        .child(
            canvas(move |b, _, _| bounds_measure.set(Some(b)), |_, _, _, _| {})
                .absolute()
                .inset_0()
                .size_full(),
        )
        .child(
            BaseSlider::new(progress_slider)
                .disabled(!has_track)
                .track_focus(&progress_focus.clone().tab_stop(has_track))
                .accessibility_label(seek_label)
                .size_full()
                .child(
                    SliderTrack::new(progress_slider)
                        .disabled(!has_track)
                        .size_full()
                        .when(has_track, |d| d.cursor_pointer())
                        .child(
                            SliderIndicator::new(progress_slider)
                                .relative()
                                .size_full()
                                .with_spring(
                                    "player-progress-spring",
                                    SpringAnimation::new(SPRING_SILK)
                                        .to(progress_target)
                                        .with_epsilon(0.004),
                                    move |el, t| {
                                        let c = t.clamp(0., 1.);
                                        let rail_h = 2.0 + 2.5 * c;
                                        let thumb_d = (11. * c).max(0.);
                                        el.child(
                                            div()
                                                .absolute()
                                                .top_0()
                                                .left_0()
                                                .right_0()
                                                .h(sz(rail_h))
                                                .bg(pal.rail_color)
                                                .when(has_track, |d| {
                                                    d.child(
                                                        div()
                                                            .h_full()
                                                            .w(relative(fraction))
                                                            .rounded_r_full()
                                                            .bg(pal.accent),
                                                    )
                                                })
                                                .children(chapters.iter().filter_map(|ch| {
                                                    if ch.start_ms == 0 || ch.start_ms >= dur_ms {
                                                        return None;
                                                    }
                                                    let left = ch.start_ms as f32 / dur_ms as f32;
                                                    let color = if ch.start_ms <= pos_ms {
                                                        pal.tick_base
                                                    } else {
                                                        pal.muted
                                                    };
                                                    Some(
                                                        div()
                                                            .absolute()
                                                            .left(relative(left))
                                                            .top_0()
                                                            .h_full()
                                                            .w(sz(2.))
                                                            .bg(color),
                                                    )
                                                })),
                                        )
                                        .children(chorus_ms.iter().filter_map(|time| {
                                            let ms = time.saturating_add_signed(-lyric_offset);
                                            if ms == 0 || ms >= dur_ms {
                                                return None;
                                            }
                                            Some(
                                                div()
                                                    .absolute()
                                                    .left(relative(ms as f32 / dur_ms as f32))
                                                    .ml(sz(-3.))
                                                    .top(sz((rail_h - 6.) / 2.))
                                                    .size(sz(6.))
                                                    .rounded_full()
                                                    .bg(if ms <= pos_ms {
                                                        pal.tick_base
                                                    } else {
                                                        pal.accent
                                                    }),
                                            )
                                        }))
                                        .children(expired_progress.map(|left| {
                                            div()
                                                .absolute()
                                                .top_0()
                                                .left(relative(left))
                                                .ml(sz(-1.))
                                                .w(sz(2.))
                                                .h(sz(rail_h + 4.))
                                                .rounded_full()
                                                .bg(pal.muted)
                                        }))
                                        .when(
                                            has_track && thumb_d > 0.5,
                                            |d| {
                                                d.child(
                                                    div()
                                                        .absolute()
                                                        .top(sz(rail_h * 0.5 - thumb_d * 0.5))
                                                        .left(relative(fraction))
                                                        .ml(sz(-thumb_d * 0.5))
                                                        .size(sz(thumb_d))
                                                        .rounded_full()
                                                        .bg(pal.accent)
                                                        .opacity(c)
                                                        .shadow(vec![BoxShadow {
                                                            color: pal.accent.opacity(0.38 * c),
                                                            offset: point(px(0.), px(0.)),
                                                            blur_radius: sz(8.),
                                                            spread_radius: px(0.),
                                                            inset: false,
                                                        }]),
                                                )
                                            },
                                        )
                                    },
                                ),
                        ),
                ),
        )
        // Cursor-following time preview pill gliding along the rail.
        .child(
            div()
                .absolute()
                .top(sz(-28.))
                .ml(sz(-22.))
                .w(sz(44.))
                .h(sz(22.))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .rounded(sz(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .whitespace_nowrap()
                        .bg(preview_bg)
                        .text_color(preview_fg)
                        .font_medium()
                        .shadow_md()
                        .child(format_duration(preview_ms))
                        .with_spring(
                            "player-scrub-vis",
                            SpringAnimation::new(SPRING_GLIDE)
                                .to(if scrub_visible { 1.0 } else { 0.0 })
                                .with_epsilon(0.005),
                            |pill, a| {
                                let c = a.clamp(0., 1.);
                                let inset = zoom_inset(2., 1. - c);
                                pill.flex_none()
                                    .min_w(sz(44.) + inset * 2.)
                                    .px(sz(6.) + inset)
                                    .h(sz(22.) + inset * 2.)
                                    .text_size(sz(11.))
                                    .opacity(c)
                            },
                        ),
                )
                .with_spring(
                    "player-scrub-x",
                    SpringAnimation::new(SPRING_SILK)
                        .to(preview_ratio.clamp(0.03, 0.97))
                        .with_epsilon(0.001),
                    |el, r| el.left(relative(r)),
                ),
        )
}
