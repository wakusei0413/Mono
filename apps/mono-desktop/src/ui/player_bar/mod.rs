mod actions;
mod controls;
mod meta;
mod progress;

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, StyledExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_audio::PlaybackState;
use rust_i18n::t;

use super::MonoApp;
use super::motion::{SPRING_SILK, duration, out_expo};
use super::widgets::{LONG_AUDIO_MS, blend, sz};

#[derive(Default, Clone, Copy)]
pub(super) struct BarMotion {
    pub(super) hover: Option<&'static str>,
    pub(super) pressed: Option<&'static str>,
    /// Incremented on Like click to play the halo.
    pub(super) like_pulse: u32,
    /// Normalized cursor X (`0..=1`) over the top progress rail for the
    /// cursor-following timestamp preview pill.
    pub(super) scrub_ratio: Option<f32>,
}

impl BarMotion {
    pub(super) fn is_hovered(&self, id: &'static str) -> bool {
        self.hover == Some(id)
    }

    pub(super) fn is_pressed(&self, id: &'static str) -> bool {
        self.pressed == Some(id)
    }
}

/// Resolved palette for the current immersion progress `p` (0 = normal bar,
/// 1 = fully immersed in the lyrics page).
#[derive(Clone, Copy)]
pub(super) struct BarPalette {
    pub(super) p: f32,
    pub(super) fg: Hsla,
    pub(super) muted: Hsla,
    pub(super) accent: Hsla,
    pub(super) rail_color: Hsla,
    pub(super) tick_base: Hsla,
    pub(super) hover_pill: Hsla,
    pub(super) active_tint: Hsla,
    pub(super) primary: Hsla,
    pub(super) primary_hover: Hsla,
    pub(super) primary_foreground: Hsla,
}

impl BarPalette {
    fn resolve(theme: &gpui_kit::component::Theme, p: f32) -> Self {
        Self {
            p,
            fg: blend(theme.foreground, white(), p),
            muted: blend(theme.muted_foreground, white().opacity(0.62), p),
            accent: blend(theme.primary, white(), p),
            rail_color: blend(theme.foreground.opacity(0.09), white().opacity(0.18), p),
            tick_base: blend(theme.background.opacity(0.85), black().opacity(0.65), p),
            hover_pill: blend(theme.foreground.opacity(0.065), white().opacity(0.11), p),
            active_tint: blend(theme.primary.opacity(0.10), white().opacity(0.14), p),
            primary: theme.primary,
            primary_hover: theme.primary_hover,
            primary_foreground: theme.primary_foreground,
        }
    }
}

pub(super) fn wire_hover(
    motion: &Entity<Cell<BarMotion>>,
    key: &'static str,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let motion = motion.clone();
    move |hovered: &bool, _, cx| {
        motion.update(cx, |m, cx| {
            let mut cur = m.get();
            let changed = if *hovered {
                let c = cur.hover != Some(key);
                cur.hover = Some(key);
                c
            } else {
                let c = cur.hover == Some(key)
                    || cur.pressed == Some(key)
                    || (key == "progress" && cur.scrub_ratio.is_some());
                if cur.hover == Some(key) {
                    cur.hover = None;
                }
                if cur.pressed == Some(key) {
                    cur.pressed = None;
                }
                if key == "progress" {
                    cur.scrub_ratio = None;
                }
                c
            };
            if changed {
                m.set(cur);
                cx.notify();
            }
        });
    }
}

pub(super) fn wire_press_down(
    motion: &Entity<Cell<BarMotion>>,
    key: &'static str,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let motion = motion.clone();
    move |_, _, cx| {
        motion.update(cx, |m, cx| {
            let mut cur = m.get();
            if cur.pressed != Some(key) {
                cur.pressed = Some(key);
                m.set(cur);
                cx.notify();
            }
        });
    }
}

pub(super) fn wire_press_up(
    motion: &Entity<Cell<BarMotion>>,
    key: &'static str,
) -> impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static {
    let motion = motion.clone();
    move |_, _, cx| {
        motion.update(cx, |m, cx| {
            let mut cur = m.get();
            if cur.pressed == Some(key) {
                cur.pressed = None;
                m.set(cur);
                cx.notify();
            }
        });
    }
}

pub fn player_bar_height() -> Pixels {
    sz(80.)
}

pub(super) struct ActionPillSpec<'a> {
    pub(super) id: &'static str,
    pub(super) icon: Icon,
    pub(super) count: Option<String>,
    pub(super) icon_color: Hsla,
    pub(super) count_color: Hsla,
    pub(super) rest_bg: Hsla,
    pub(super) hover_bg: Hsla,
    pub(super) halo: Option<(u32, Hsla)>,
    pub(super) tooltip_text: String,
    pub(super) motion_state: &'a Entity<Cell<BarMotion>>,
    pub(super) motion: BarMotion,
}

/// Unified pill button for left-side track actions (like / comments).
/// Icons remain razor-sharp at fixed integer size; motion lives in the smooth
/// background blend and optional `OutExpo` click halo.
pub(super) fn action_pill(
    spec: ActionPillSpec<'_>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let ActionPillSpec {
        id,
        icon,
        count,
        icon_color,
        count_color,
        rest_bg,
        hover_bg,
        halo,
        tooltip_text,
        motion_state,
        motion,
    } = spec;
    let hovered = motion.is_hovered(id);
    let pressed = motion.is_pressed(id);
    let bg_target = if pressed {
        1.0
    } else if hovered {
        0.72
    } else {
        0.0
    };
    let has_count = count.is_some();

    div()
        .id(id)
        .relative()
        .flex_none()
        .cursor_pointer()
        .on_hover(wire_hover(motion_state, id))
        .on_mouse_down(MouseButton::Left, wire_press_down(motion_state, id))
        .on_mouse_up(MouseButton::Left, wire_press_up(motion_state, id))
        .on_click(on_click)
        .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
        .when_some(halo.filter(|(seq, _)| *seq > 0), |d, (seq, color)| {
            d.child(
                div()
                    .absolute()
                    .rounded_full()
                    .border_1()
                    .border_color(color)
                    .with_animation(
                        (SharedString::from(format!("{id}-halo")), seq as usize),
                        Animation::new(duration::HALO).with_easing(out_expo),
                        |ring, t| {
                            let pad = -7. * t;
                            ring.top(sz(pad))
                                .bottom(sz(pad))
                                .left(sz(pad))
                                .right(sz(pad))
                                .opacity(0.45 * (1. - t))
                        },
                    ),
            )
        })
        .child(
            h_flex()
                .h(sz(30.))
                .when(has_count, |d| d.px(sz(9.)).gap(sz(5.)))
                .when(!has_count, |d| d.w(sz(30.)).justify_center())
                .items_center()
                .rounded_full()
                .child(
                    div()
                        .size(sz(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(icon_color)
                        .child(icon.size(sz(16.))),
                )
                .when_some(count, |d, n| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(sz(11.))
                            .line_height(sz(13.))
                            .font_medium()
                            .text_color(count_color)
                            .whitespace_nowrap()
                            .child(n),
                    )
                })
                .with_spring(
                    SharedString::from(format!("{id}-bg")),
                    SpringAnimation::new(SPRING_SILK)
                        .to(bg_target)
                        .with_epsilon(0.004),
                    move |pill, t| pill.bg(blend(rest_bg, hover_bg, t)),
                ),
        )
}

pub(super) struct TransportBtnSpec<'a> {
    pub(super) id: &'static str,
    pub(super) icon: Icon,
    pub(super) icon_px: f32,
    pub(super) fg: Hsla,
    pub(super) hover_fg: Hsla,
    pub(super) active_bg: Hsla,
    pub(super) hover_bg: Hsla,
    pub(super) nudge_x: f32,
    pub(super) disabled: bool,
    pub(super) tooltip_text: String,
    pub(super) motion_state: &'a Entity<Cell<BarMotion>>,
    pub(super) motion: BarMotion,
}

/// Clean circular transport button: razor-sharp fixed-size icon, critically-
/// damped hover luminance fill, active pill tint (no stray dots), and directional
/// glide on Prev / Next.
pub(super) fn transport_btn(
    spec: TransportBtnSpec<'_>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let TransportBtnSpec {
        id,
        icon,
        icon_px,
        fg,
        hover_fg,
        active_bg,
        hover_bg,
        nudge_x,
        disabled,
        tooltip_text,
        motion_state,
        motion,
    } = spec;
    let hovered = !disabled && motion.is_hovered(id);
    let pressed = !disabled && motion.is_pressed(id);
    let hover_target = if pressed {
        1.0
    } else if hovered {
        0.70
    } else {
        0.0
    };
    let nudge_target = if pressed {
        1.0
    } else if hovered {
        0.55
    } else {
        0.0
    };

    div()
        .id(id)
        .size(sz(34.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .when(disabled, |d| d.opacity(0.32))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .on_hover(wire_hover(motion_state, id))
                .on_mouse_down(MouseButton::Left, wire_press_down(motion_state, id))
                .on_mouse_up(MouseButton::Left, wire_press_up(motion_state, id))
                .on_click(on_click)
        })
        .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
        .child(
            div()
                .size(sz(34.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon.size(sz(icon_px)))
                        .with_spring(
                            SharedString::from(format!("{id}-nudge")),
                            SpringAnimation::new(SPRING_SILK)
                                .to(nudge_target)
                                .with_epsilon(0.004),
                            move |el, t| el.left(sz(nudge_x * t)),
                        ),
                )
                .with_spring(
                    SharedString::from(format!("{id}-bg")),
                    SpringAnimation::new(SPRING_SILK)
                        .to(hover_target)
                        .with_epsilon(0.004),
                    move |el, t| {
                        let c = t.clamp(0., 1.);
                        el.bg(blend(active_bg, hover_bg, c))
                            .text_color(blend(fg, hover_fg, c))
                    },
                ),
        )
}

impl MonoApp {
    pub(super) fn render_player_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let progress_focus = window
            .use_keyed_state("player-progress-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let volume_focus = window
            .use_keyed_state("player-volume-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let motion_state = window.use_keyed_state("player-bar-motion", cx, |_, _| {
            Cell::new(BarMotion::default())
        });
        let progress_bounds = window
            .use_keyed_state("player-progress-bounds", cx, |_, _| {
                Rc::new(Cell::new(None::<Bounds<Pixels>>))
            })
            .read(cx)
            .clone();
        let motion = motion_state.read(cx).get();

        let s = self.state.read(cx);
        let track = s.current_track().cloned();
        let status = s.status.clone();
        let mode = s.settings.mode;
        let official = s.on_official_player();
        let has_takeover = s.current_takeover.is_some();
        let substitute = s.current_substitute.filter(|_| {
            matches!(
                status.state,
                PlaybackState::Loading | PlaybackState::Playing | PlaybackState::Paused
            )
        });
        let volume = s.settings.volume;
        let liked = track.as_ref().is_some_and(|t| s.is_liked(t));
        let show_lyrics = s.show_lyrics;
        let show_queue = s.show_queue;
        let supports_comments = track.as_ref().is_some_and(|t| {
            s.provider_caps(t.key.provider)
                .has(mono_core::Capability::Comments)
        });
        let like_count = s.like_count.clone();
        let comment_count = s
            .comments
            .ready()
            .map(|c| mono_core::format_compact(c.total));
        let has_track = track.is_some();
        let chapters = s.chapters.clone();
        let expired_progress = s.expired_progress_fraction();
        let pos_ms = status.position.as_millis() as u64;
        let dur_ms = status.duration.as_millis() as u64;
        let chorus_ms = if has_track && s.lyrics.ready().is_some() {
            s.chorus_ms.clone()
        } else {
            Vec::new()
        };
        let lyric_offset = s.lyric_offset_ms;
        let long_form = !chapters.is_empty()
            || track
                .as_ref()
                .is_some_and(|t| t.duration_ms.max(dur_ms) > LONG_AUDIO_MS);
        let active_chapter = (!chapters.is_empty()).then(|| {
            chapters
                .iter()
                .rev()
                .find(|c| c.start_ms <= pos_ms)
                .unwrap_or(&chapters[0])
                .title
                .clone()
        });
        let loading = status.state == PlaybackState::Loading;
        let playing = matches!(
            status.state,
            PlaybackState::Playing | PlaybackState::Loading
        );

        let state = self.state.clone();
        let app = cx.entity().clone();
        let cover_in_flight = self.lyrics_overlay.flight_active;
        let bar_cover_bounds = self.lyrics_overlay.bar_cover_bounds.clone();
        let p = self.lyrics_overlay.progress;
        let theme = cx.theme();
        let palette = BarPalette::resolve(theme, p);
        let bar_bg = blend(theme.background, black().opacity(0.24), p);
        let border_color = blend(theme.border.opacity(0.6), white().opacity(0.12), p);
        let fraction = self.progress.read(cx).percentage().end;
        let vol_fraction = self.volume.read(cx).percentage().end;

        let left = meta::render_meta(
            meta::MetaProps {
                state: &state,
                app: &app,
                track: track.as_ref(),
                palette,
                motion_state: &motion_state,
                motion,
                bar_cover_bounds,
                cover_in_flight,
                show_lyrics,
                liked,
                like_count,
                supports_comments,
                comment_count,
                official,
                has_takeover,
                substitute,
                active_chapter,
            },
            cx,
        );

        let center = controls::render_controls(
            self,
            controls::ControlsProps {
                state: &state,
                palette,
                motion_state: &motion_state,
                motion,
                mode,
                has_track,
                long_form,
                loading,
                playing,
                show_queue,
            },
            window,
        );

        let right = actions::render_actions(
            actions::ActionsProps {
                app: &app,
                state: &state,
                volume_slider: &self.volume,
                volume_focus: &volume_focus,
                palette,
                motion_state: &motion_state,
                motion,
                volume,
                vol_fraction,
                pos_ms,
                dur_ms,
            },
            window,
            cx,
        );

        let top_progress = progress::render_progress(progress::ProgressProps {
            progress_slider: &self.progress,
            progress_focus: &progress_focus,
            progress_bounds,
            motion_state: &motion_state,
            motion,
            palette,
            seeking: self.seeking,
            has_track,
            fraction,
            pos_ms,
            dur_ms,
            chapters,
            chorus_ms,
            lyric_offset,
            expired_progress,
            progress_active: self.seeking
                || progress_focus.is_focused(window)
                || motion.is_hovered("progress"),
            seek_label: t!("player.seek").into_owned(),
        });

        // Fixed outer bar height (80px):
        // - Top 2px progress rail sits flush at y = 0..2px (overlaid so it
        //   never steals 12px of flow space from the top!).
        // - Content row fills y = 2..80px (78px), giving EXACT 1:1 vertical
        //   symmetry (13px above & 13px below the 52px cover; 17px above &
        //   17px below the 44px play button).
        div()
            .relative()
            .w_full()
            .h(player_bar_height())
            .flex_none()
            .bg(bar_bg)
            .when(self.glass, |bar| {
                bar.border_t_1().border_color(border_color)
            })
            .text_color(palette.fg)
            // Content row (exact vertical symmetry below the 2px rail)
            .child(
                h_flex()
                    .w_full()
                    .h_full()
                    .pt(sz(2.))
                    .px_5()
                    .gap_4()
                    .items_center()
                    .child(left)
                    .child(center)
                    .child(right),
            )
            // Overlaid top progress rail: flush at y = 0..2px (expands downward
            // to 4px on hover without shifting the bar's vertical balance).
            .child(top_progress)
    }
}
