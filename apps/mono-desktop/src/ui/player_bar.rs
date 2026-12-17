use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::slider::{Slider as BaseSlider, SliderIndicator, SliderTrack};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_audio::PlaybackState;
use mono_core::{PlayMode, Track, format_duration};
use rust_i18n::t;

use super::MonoApp;
use super::motion::{SPRING_GLIDE, SPRING_SILK, duration, out_expo, out_quint};
use super::widgets::{LONG_AUDIO_MS, album_link, blend, cover, lucide, own_icon, sz};
use crate::assets::own;
use crate::state::{AppState, Route};

#[derive(Default, Clone, Copy)]
struct BarMotion {
    hover: Option<&'static str>,
    pressed: Option<&'static str>,
    /// Incremented on Like click to play the halo.
    like_pulse: u32,
    /// Normalized cursor X (`0..=1`) over the top progress rail for the
    /// cursor-following timestamp preview pill.
    scrub_ratio: Option<f32>,
}

impl BarMotion {
    fn is_hovered(&self, id: &'static str) -> bool {
        self.hover == Some(id)
    }

    fn is_pressed(&self, id: &'static str) -> bool {
        self.pressed == Some(id)
    }
}

fn wire_hover(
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

fn wire_press_down(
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

fn wire_press_up(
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

fn now_artist_links(state: &Entity<AppState>, track: &Track, color: Hsla, hover: Hsla) -> Div {
    let mut names = String::new();
    let mut ranges = Vec::new();
    let mut artist_ids = Vec::new();
    for (i, artist) in track.artists.iter().enumerate() {
        if i > 0 {
            names.push_str(" / ");
        }
        let start = names.len();
        names.push_str(&artist.name.replace(['\r', '\n'], " "));
        if !artist.id.is_empty() {
            ranges.push(start..names.len());
            artist_ids.push(artist.id.clone());
        }
    }
    let state = state.clone();
    let provider = track.key.provider;
    div()
        .min_w_0()
        .truncate()
        .text_xs()
        .text_color(color)
        .hover(|d| d.text_color(hover))
        .child(
            InteractiveText::new("now-artists", StyledText::new(names)).on_click(
                ranges,
                move |i, _, cx| {
                    cx.stop_propagation();
                    state.update(cx, |s, cx| {
                        s.navigate(Route::Artist(provider, artist_ids[i].clone()), cx)
                    });
                },
            ),
        )
}

pub fn player_bar_height() -> Pixels {
    sz(80.)
}

/// Linear blend of two colors (in RGB space), `t` in 0..=1.
/// Unified pill button for left-side track actions (like / comments).
/// Icons remain razor-sharp at fixed integer size; motion lives in the smooth
/// background blend and optional `OutExpo` click halo.
#[allow(clippy::too_many_arguments)]
fn action_pill(
    id: &'static str,
    icon: Icon,
    count: Option<String>,
    icon_color: Hsla,
    count_color: Hsla,
    rest_bg: Hsla,
    hover_bg: Hsla,
    halo: Option<(u32, Hsla)>,
    tooltip_text: String,
    motion_state: &Entity<Cell<BarMotion>>,
    motion: BarMotion,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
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

/// Clean circular transport button: razor-sharp fixed-size icon, critically-
/// damped hover luminance fill, active pill tint (no stray dots), and directional
/// glide on Prev / Next.
#[allow(clippy::too_many_arguments)]
fn transport_btn(
    id: &'static str,
    icon: Icon,
    icon_px: f32,
    fg: Hsla,
    hover_fg: Hsla,
    active_bg: Hsla,
    hover_bg: Hsla,
    nudge_x: f32,
    disabled: bool,
    tooltip_text: String,
    motion_state: &Entity<Cell<BarMotion>>,
    motion: BarMotion,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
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
        let takeover = s.current_takeover.clone();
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
        let advanced_fx = self.state.read(cx).settings.theme.advanced_visual_effects;
        let bar_crystal = (advanced_fx && crate::gpu_fx::is_available())
            .then(|| {
                let t = track.as_ref()?;
                use std::hash::{Hash as _, Hasher as _};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                t.key.hash(&mut h);
                let stage_px =
                    (super::widgets::BAR_COVER * super::lyrics::BAR_CRYSTAL_SCALE).round() as u32;
                let spec = super::crystal_cover::CrystalSpec {
                    route_key: h.finish(),
                    cover_url: t.album.cover_url.clone(),
                    round_shape: false,
                    content: if t.album.cover_url.is_some() {
                        super::crystal_cover::CrystalContent::Cover
                    } else {
                        super::crystal_cover::CrystalContent::Placeholder
                    },
                    stage_px,
                    cover_fetch_px: 160,
                    force_dark: self.lyrics_progress > 0.35,
                    face_front: true,
                    interactive: false,
                    animate_on_init: false,
                    music_reactive: false,
                };
                let entity = match &self.bar_crystal {
                    Some(existing) => {
                        existing.update(cx, |v, cx| v.sync_spec(spec, cx));
                        existing.clone()
                    }
                    None => {
                        let e = cx.new(|cx| super::crystal_cover::CrystalCoverView::new(spec, cx));
                        self.bar_crystal = Some(e.clone());
                        e
                    }
                };
                Some((stage_px as f32, entity))
            })
            .flatten();
        let cover_in_flight = self.flight_active;
        let theme = cx.theme();
        let bar_cover_bounds = self.bar_cover_bounds.clone();
        // 0 = normal bar, 1 = fully immersed in the lyrics page.
        let p = self.lyrics_progress;
        let fg = blend(theme.foreground, white(), p);
        let muted = blend(theme.muted_foreground, white().opacity(0.62), p);
        let accent = blend(theme.primary, white(), p);
        let progress_active =
            self.seeking || progress_focus.is_focused(window) || motion.is_hovered("progress");
        let volume_active = volume_focus.is_focused(window) || motion.is_hovered("volume");
        let fraction = self.progress.read(cx).percentage().end;
        let vol_fraction = self.volume.read(cx).percentage().end;
        let rail_color = blend(theme.foreground.opacity(0.09), white().opacity(0.18), p);
        let tick_base = blend(theme.background.opacity(0.85), black().opacity(0.65), p);
        let hover_pill = blend(theme.foreground.opacity(0.065), white().opacity(0.11), p);
        let active_tint = blend(theme.primary.opacity(0.10), white().opacity(0.14), p);

        let mode_icon = match mode {
            PlayMode::RepeatAll => lucide("repeat"),
            PlayMode::RepeatOne => lucide("repeat-1"),
            PlayMode::Shuffle => lucide("shuffle"),
        };
        let mode_active = mode != PlayMode::RepeatAll;
        let volume_icon = match volume {
            v if v <= 0.001 => lucide("volume-x"),
            v if v < 0.5 => lucide("volume-1"),
            _ => lucide("volume-2"),
        };

        let progress_target = if has_track && progress_active {
            1.0
        } else {
            0.0
        };
        let volume_target = if volume_active { 1.0 } else { 0.0 };

        // Cursor-following scrub preview (glides smoothly along the top edge).
        let scrub_ratio = if self.seeking {
            Some(fraction)
        } else {
            motion.scrub_ratio
        };
        let scrub_visible = has_track && dur_ms > 0 && scrub_ratio.is_some();
        let preview_ratio = scrub_ratio.unwrap_or(fraction);
        let preview_ms = (dur_ms as f64 * preview_ratio as f64).round() as u64;
        let preview_bg = blend(rgb(0x181b20).into(), hsla(0., 0., 1., 0.94), p);
        let preview_fg = blend(white(), rgb(0x161a21).into(), p);

        // Key for smooth `OutQuint` track-switch slide on the left metadata.
        let track_anim_key = {
            use std::hash::{Hash as _, Hasher as _};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            if let Some(t) = &track {
                t.key.hash(&mut h);
            }
            h.finish() as usize
        };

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
            .bg(blend(theme.background, black().opacity(0.24), p))
            .when(self.glass, |bar| {
                bar.border_t_1()
                    .border_color(blend(theme.border.opacity(0.6), white().opacity(0.12), p))
            })
            .text_color(fg)
            // Content row (exact vertical symmetry below the 2px rail)
            .child(
                h_flex()
                    .w_full()
                    .h_full()
                    .pt(sz(2.))
                    .px_5()
                    .gap_4()
                    .items_center()
                    // Left: tightly grouped track identity + actions
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .justify_start()
                            .gap_3()
                            .items_center()
                            .when_some(track.clone(), |this, t| {
                                let cover_w = super::widgets::BAR_COVER * (1.0 - p);
                                let state = state.clone();
                                let state_like = state.clone();
                                let motion_like = motion_state.clone();
                                let state_comments = state.clone();
                                let state_links = state.clone();
                                let state_more = state.clone();
                                let app_more = app.clone();
                                let t_like = t.clone();
                                let t_more = t.clone();
                                let cover_target = if motion.is_hovered("cover") { 1.0 } else { 0.0 };

                                let this = this
                                    .when(p < 1.0, |this| {
                                        this.child(
                                            div()
                                                .id("now-cover")
                                                .flex_none()
                                                .w(sz(cover_w))
                                                .h(sz(super::widgets::BAR_COVER))
                                                .mr(sz(-12. * p))
                                                .opacity(1.0 - p)
                                                .relative()
                                                .cursor_pointer()
                                                .on_hover(wire_hover(&motion_state, "cover"))
                                                .tooltip(|window, cx| {
                                                    Tooltip::new(
                                                        t!("player.open_lyrics").to_string(),
                                                    )
                                                    .build(window, cx)
                                                })
                                                .on_click(move |_, _, cx| {
                                                    state.update(cx, |s, cx| {
                                                        s.show_lyrics = !s.show_lyrics;
                                                        cx.notify();
                                                    })
                                                })
                                                .when(cover_in_flight, |d| d.opacity(0.))
                                                .child(
                                                    div()
                                                        .relative()
                                                        .size(sz(super::widgets::BAR_COVER))
                                                        .when(bar_crystal.is_none(), |d| {
                                                            d.rounded(sz(8.)).overflow_hidden()
                                                        })
                                                        .child(
                                                            if let Some((stage_px, crystal)) =
                                                                bar_crystal
                                                            {
                                                                let inset = (stage_px
                                                                    - super::widgets::BAR_COVER)
                                                                    * 0.5;
                                                                div()
                                                                    .absolute()
                                                                    .left(sz(-inset))
                                                                    .top(sz(-inset))
                                                                    .child(crystal)
                                                                    .into_any_element()
                                                            } else {
                                                                cover(
                                                                    t.album.cover_url.as_deref(),
                                                                    super::widgets::BAR_COVER,
                                                                    cx,
                                                                )
                                                            },
                                                        )
                                                        .with_spring(
                                                            "now-cover-spring",
                                                            SpringAnimation::new(SPRING_GLIDE)
                                                                .to(cover_target)
                                                                .with_epsilon(0.004),
                                                            move |el, h| {
                                                                let c = h.clamp(0., 1.);
                                                                el.top(sz(-1.5 * c)).child(
                                                                    div()
                                                                        .absolute()
                                                                        .inset_0()
                                                                        .rounded(sz(8.))
                                                                        .flex()
                                                                        .items_center()
                                                                        .justify_center()
                                                                        .bg(black()
                                                                            .opacity(0.36 * c))
                                                                        .text_color(white())
                                                                        .opacity(c)
                                                                        .child(
                                                                            div()
                                                                                .relative()
                                                                                .top(sz(
                                                                                    3. * (1. - c),
                                                                                ))
                                                                                .child(Icon::new(
                                                                                    if show_lyrics {
                                                                                        IconName::ChevronDown
                                                                                    } else {
                                                                                        IconName::ChevronUp
                                                                                    },
                                                                                )),
                                                                        ),
                                                                )
                                                            },
                                                        ),
                                                )
                                                .when(p == 0.0 && !cover_in_flight, |d| {
                                                    d.child(super::lyrics::measure_bar(
                                                        bar_cover_bounds.clone(),
                                                    ))
                                                }),
                                        )
                                    })
                                    .when(!show_lyrics, |this| {
                                        this.child(
                                            // Shrink without growing: hugs text width so actions
                                            // stay paired on the left, yet truncates smoothly on
                                            // long names. New tracks glide in on `OutQuint`.
                                            v_flex()
                                                .relative()
                                                .min_w_0()
                                                .flex_shrink(1.)
                                                .overflow_hidden()
                                                .gap_0p5()
                                                .child(
                                                    album_link(
                                                        &state_links,
                                                        &t,
                                                        "now-title",
                                                        t.name.replace(['\r', '\n'], " "),
                                                        theme.primary,
                                                    )
                                                    .text_sm()
                                                    .font_medium(),
                                                )
                                                .child(
                                                    h_flex()
                                                        .gap_1p5()
                                                        .items_center()
                                                        .min_w_0()
                                                        .child(
                                                            now_artist_links(
                                                                &state_links,
                                                                &t,
                                                                muted,
                                                                fg,
                                                            )
                                                            .when(active_chapter.is_some(), |d| {
                                                                d.max_w(relative(0.7))
                                                            }),
                                                        )
                                                        .when_some(
                                                            active_chapter.clone(),
                                                            |d, ch| {
                                                                let state_ch = state_links.clone();
                                                                let tip = t!(
                                                                    "player.chapter_tooltip",
                                                                    title = ch
                                                                )
                                                                .into_owned();
                                                                d.child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(muted)
                                                                        .flex_none()
                                                                        .child("·"),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .id("now-chapter")
                                                                        .min_w_0()
                                                                        .flex_1()
                                                                        .text_xs()
                                                                        .text_color(
                                                                            theme
                                                                                .primary
                                                                                .opacity(0.9),
                                                                        )
                                                                        .truncate()
                                                                        .cursor_pointer()
                                                                        .hover(|s| s.underline())
                                                                        .tooltip(
                                                                            move |window, cx| {
                                                                                Tooltip::new(
                                                                                    tip.clone(),
                                                                                )
                                                                                .build(window, cx)
                                                                            },
                                                                        )
                                                                        .on_click(
                                                                            move |_, _, cx| {
                                                                                state_ch.update(
                                                                                    cx,
                                                                                    |s, cx| {
                                                                                        s.show_lyrics = true;
                                                                                        s.show_queue = false;
                                                                                        s.now_tab =
                                                                                            crate::state::NowTab::Chapters;
                                                                                        cx.notify();
                                                                                    },
                                                                                );
                                                                            },
                                                                        )
                                                                        .child(ch),
                                                                )
                                                            },
                                                        ),
                                                )
                                                .with_animation(
                                                    ("bar-track-enter", track_anim_key),
                                                    Animation::new(duration::ROW_ENTER)
                                                        .with_easing(out_quint),
                                                    |el, t| {
                                                        el.top(sz(5. * (1. - t))).opacity(t)
                                                    },
                                                ),
                                        )
                                    });

                                let like_rest_bg = if liked {
                                    active_tint
                                } else {
                                    transparent_black()
                                };
                                let like_hover_bg = if liked {
                                    blend(theme.primary.opacity(0.16), white().opacity(0.20), p)
                                } else {
                                    hover_pill
                                };

                                let actions = h_flex()
                                    .items_center()
                                    .flex_none()
                                    .gap_1()
                                    .when(!show_lyrics, |d| {
                                        d.ml_1().child(action_pill(
                                            "like-now",
                                            if liked {
                                                own_icon(own::HEART_FILL)
                                            } else {
                                                Icon::new(IconName::Heart)
                                            },
                                            like_count.clone(),
                                            if liked { accent } else { fg.opacity(0.78) },
                                            if liked { accent.opacity(0.92) } else { muted },
                                            like_rest_bg,
                                            like_hover_bg,
                                            Some((motion.like_pulse, accent)),
                                            if liked {
                                                t!("player.unlike").to_string()
                                            } else {
                                                t!("player.like").to_string()
                                            },
                                            &motion_state,
                                            motion,
                                            move |_, _, cx| {
                                                motion_like.update(cx, |m, cx| {
                                                    let mut cur = m.get();
                                                    cur.like_pulse = cur.like_pulse.wrapping_add(1);
                                                    m.set(cur);
                                                    cx.notify();
                                                });
                                                state_like
                                                    .update(cx, |s, cx| s.toggle_like(&t_like, cx))
                                            },
                                        ))
                                    })
                                    .when(supports_comments && !show_lyrics, |d| {
                                        d.child(action_pill(
                                            "comments",
                                            lucide("message-square"),
                                            comment_count.clone(),
                                            fg.opacity(0.78),
                                            muted,
                                            transparent_black(),
                                            hover_pill,
                                            None,
                                            t!("player.comments").to_string(),
                                            &motion_state,
                                            motion,
                                            move |_, _, cx| {
                                                state_comments
                                                    .update(cx, |s, cx| s.toggle_comments(cx))
                                            },
                                        ))
                                    })
                                    .child({
                                        let pid = t_more.key.provider;
                                        let has_album = !t_more.album.id.is_empty();
                                        let first_artist = t_more
                                            .artists
                                            .first()
                                            .filter(|a| !a.id.is_empty())
                                            .cloned();
                                        let has_takeover = takeover.is_some();
                                        Button::new("more-now")
                                            .ghost()
                                            .small()
                                            .rounded_full()
                                            .size(sz(30.))
                                            .text_color(fg.opacity(0.78))
                                            .icon(lucide("ellipsis"))
                                            .tooltip(t!("player.more"))
                                            .dropdown_menu_with_anchor(
                                                Anchor::BottomLeft,
                                                move |mut menu, _, _| {
                                                    {
                                                        let app = app_more.clone();
                                                        let track = t_more.clone();
                                                        menu = menu.item(
                                                            PopupMenuItem::new(t!(
                                                                "player.add_to_playlist"
                                                            ))
                                                            .icon(lucide("list-music"))
                                                            .on_click(move |_, window, cx| {
                                                                let track = track.clone();
                                                                app.update(cx, |this, cx| {
                                                                    this.open_add_to_playlist(
                                                                        track, window, cx,
                                                                    )
                                                                });
                                                            }),
                                                        );
                                                    }
                                                    menu = menu.item(PopupMenuItem::separator());
                                                    if !official {
                                                        let app = app_more.clone();
                                                        menu = menu.item(
                                                            PopupMenuItem::new(t!(
                                                                "signal_path.title"
                                                            ))
                                                            .icon(lucide("activity"))
                                                            .on_click(move |_, window, cx| {
                                                                app.update(cx, |this, cx| {
                                                                    this.open_signal_path_dialog(
                                                                        window, cx,
                                                                    )
                                                                });
                                                            }),
                                                        );
                                                    }
                                                    {
                                                        let app = app_more.clone();
                                                        let track = t_more.clone();
                                                        menu = menu.item(
                                                            PopupMenuItem::new(t!(
                                                                "properties.title"
                                                            ))
                                                            .icon(lucide("info"))
                                                            .on_click(move |_, window, cx| {
                                                                let track = track.clone();
                                                                app.update(cx, |this, cx| {
                                                                    this.open_track_properties(
                                                                        track, window, cx,
                                                                    )
                                                                });
                                                            }),
                                                        );
                                                    }
                                                    if has_takeover {
                                                        let state = state_more.clone();
                                                        menu = menu.item(
                                                            PopupMenuItem::new(t!(
                                                                "signal_path.use_online"
                                                            ))
                                                            .icon(lucide("refresh-cw"))
                                                            .on_click(move |_, _, cx| {
                                                                state.update(cx, |s, cx| {
                                                                    s.play_original_online_stream(
                                                                        cx,
                                                                    )
                                                                });
                                                            }),
                                                        );
                                                    }
                                                    if has_album || first_artist.is_some() {
                                                        menu =
                                                            menu.item(PopupMenuItem::separator());
                                                    }
                                                    if has_album {
                                                        let state = state_more.clone();
                                                        let album_id = t_more.album.id.clone();
                                                        menu = menu.item(
                                                            PopupMenuItem::new(t!(
                                                                "player.view_album"
                                                            ))
                                                            .icon(lucide("disc-3"))
                                                            .on_click(move |_, _, cx| {
                                                                let id = album_id.clone();
                                                                state.update(cx, |s, cx| {
                                                                    s.navigate(
                                                                        crate::state::Route::Album(
                                                                            pid, id,
                                                                        ),
                                                                        cx,
                                                                    )
                                                                });
                                                            }),
                                                        );
                                                    }
                                                    if let Some(artist) = first_artist.clone() {
                                                        let state = state_more.clone();
                                                        let artist_id = artist.id;
                                                        menu = menu.item(
                                                            PopupMenuItem::new(t!(
                                                                "player.view_artist",
                                                                name = artist.name
                                                            ))
                                                            .icon(lucide("mic-vocal"))
                                                            .on_click(move |_, _, cx| {
                                                                let id = artist_id.clone();
                                                                state.update(cx, |s, cx| {
                                                                    s.navigate(
                                                                        crate::state::Route::Artist(
                                                                            pid, id,
                                                                        ),
                                                                        cx,
                                                                    )
                                                                });
                                                            }),
                                                        );
                                                    }
                                                    menu
                                                },
                                            )
                                    });
                                this.child(actions)
                            })
                            .when(!has_track, |this| {
                                this.child(cover(None, super::widgets::BAR_COVER, cx))
                                    .child(
                                        v_flex()
                                            .min_w_0()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_medium()
                                                    .truncate()
                                                    .child(t!("tray.nothing_playing")),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .truncate()
                                                    .child(t!("player.choose_track")),
                                            ),
                                    )
                            }),
                    )
                    // Center: dead-center transport controls
                    .child({
                        let play_hovered = motion.is_hovered("play");
                        let play_pressed = motion.is_pressed("play");
                        let play_target = if play_pressed {
                            -1.0
                        } else if play_hovered {
                            1.0
                        } else {
                            0.0
                        };
                        let play_fg = blend(theme.primary_foreground, rgb(0x151719).into(), p);
                        let play_bg_hover = blend(theme.primary_hover, white().opacity(0.92), p);
                        let play_pressure = self.play_button_spring.sample(play_target, window);
                        let hover_t = play_pressure.clamp(0., 1.);
                        let press_t = (-play_pressure).clamp(0., 1.);
                        let play_size = sz(44. + 1.4 * hover_t - 3. * press_t);
                        let pause_alpha = self.play_glyph_spring.sample(f32::from(playing), window).clamp(0., 1.);

                        h_flex()
                            .flex_none()
                            .justify_center()
                            .gap_2()
                            .items_center()
                            .child(transport_btn(
                                "mode",
                                mode_icon,
                                16.,
                                if mode_active { accent } else { muted },
                                if mode_active { accent } else { fg },
                                if mode_active {
                                    active_tint
                                } else {
                                    transparent_black()
                                },
                                hover_pill,
                                0.,
                                false,
                                mode.label().to_string(),
                                &motion_state,
                                motion,
                                {
                                    let state = state.clone();
                                    move |_, _, cx| state.update(cx, |s, cx| s.cycle_mode(cx))
                                },
                            ))
                            .when(long_form, |d| {
                                d.child(
                                    Button::new("skip-back-15")
                                        .ghost()
                                        .small()
                                        .rounded_full()
                                        .text_color(muted)
                                        .label("−15s")
                                        .disabled(!has_track)
                                        .tooltip(t!("player.skip_back_15"))
                                        .on_click({
                                            let state = state.clone();
                                            move |_, _, cx| {
                                                state.update(cx, |s, cx| s.skip_by(-15, cx))
                                            }
                                        }),
                                )
                            })
                            .child(transport_btn(
                                "prev",
                                own_icon(own::PREV),
                                17.,
                                fg.opacity(0.90),
                                fg,
                                transparent_black(),
                                hover_pill,
                                -2.0,
                                !has_track,
                                t!("player.previous").to_string(),
                                &motion_state,
                                motion,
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
                                    .on_hover(wire_hover(&motion_state, "play"))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        wire_press_down(&motion_state, "play"),
                                    )
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        wire_press_up(&motion_state, "play"),
                                    )
                                    .tooltip(|window, cx| {
                                        Tooltip::new(t!("player.play_pause").to_string())
                                            .build(window, cx)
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
                                            .bg(blend(accent, play_bg_hover, hover_t))
                                            .shadow(vec![BoxShadow {
                                                color: black().opacity(0.09 + 0.06 * hover_t),
                                                offset: point(px(0.), sz(2.)),
                                                blur_radius: sz(8. + 4. * hover_t),
                                                spread_radius: sz(-2.),
                                                inset: false,
                                            }])
                                            .when(loading, |d| d.child(Icon::new(IconName::LoaderCircle).size(sz(18.))))
                                            .when(!loading && pause_alpha > 0., |d| {
                                                d.child(div().absolute().inset_0().flex().items_center().justify_center()
                                                    .opacity(pause_alpha).child(own_icon(own::PAUSE).size(sz(18.))))
                                            })
                                            .when(!loading && pause_alpha < 1., |d| {
                                                d.child(div().absolute().inset_0().flex().items_center().justify_center()
                                                    .opacity(1. - pause_alpha).child(own_icon(own::PLAY).size(sz(18.))))
                                            }),
                                    ),
                            )
                            .child(transport_btn(
                                "next",
                                own_icon(own::NEXT),
                                17.,
                                fg.opacity(0.90),
                                fg,
                                transparent_black(),
                                hover_pill,
                                2.0,
                                !has_track,
                                t!("player.next").to_string(),
                                &motion_state,
                                motion,
                                {
                                    let state = state.clone();
                                    move |_, _, cx| state.update(cx, |s, cx| s.next(cx))
                                },
                            ))
                            .when(long_form, |d| {
                                d.child(
                                    Button::new("skip-fwd-15")
                                        .ghost()
                                        .small()
                                        .rounded_full()
                                        .text_color(muted)
                                        .label("+15s")
                                        .disabled(!has_track)
                                        .tooltip(t!("player.skip_fwd_15"))
                                        .on_click({
                                            let state = state.clone();
                                            move |_, _, cx| {
                                                state.update(cx, |s, cx| s.skip_by(15, cx))
                                            }
                                        }),
                                )
                            })
                            .child(transport_btn(
                                "queue",
                                lucide("list-music"),
                                16.,
                                if show_queue { accent } else { muted },
                                if show_queue { accent } else { fg },
                                if show_queue {
                                    active_tint
                                } else {
                                    transparent_black()
                                },
                                hover_pill,
                                0.,
                                false,
                                t!("player.queue").to_string(),
                                &motion_state,
                                motion,
                                {
                                    let state = state.clone();
                                    move |_, _, cx| state.update(cx, |s, cx| s.toggle_queue(cx))
                                },
                            ))
                    })
                    // Right: calm timestamp, minimal audio capsule, cohesive pill volume bar
                    .child(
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
                                            .text_color(fg.opacity(0.78))
                                            .child(format_duration(pos_ms)),
                                    )
                                    .child(div().text_color(muted.opacity(0.5)).child("/"))
                                    .child(div().text_color(muted).child(format_duration(dur_ms))),
                            )
                            .child(super::audio_controls::audio_controls(
                                &app, &state, fg, accent, p, window, cx,
                            ))
                            .child(
                                h_flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_1()
                                    .child(transport_btn(
                                        "mute",
                                        volume_icon,
                                        16.,
                                        muted,
                                        fg,
                                        transparent_black(),
                                        hover_pill,
                                        0.,
                                        false,
                                        t!("player.volume").to_string(),
                                        &motion_state,
                                        motion,
                                        {
                                            let state = state.clone();
                                            move |_, _, cx| {
                                                state.update(cx, |s, cx| {
                                                    let v = if s.settings.volume > 0.0 {
                                                        0.0
                                                    } else {
                                                        0.8
                                                    };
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
                                            .on_hover(wire_hover(&motion_state, "volume"))
                                            .child(
                                                BaseSlider::new(&self.volume)
                                                    .track_focus(&volume_focus)
                                                    .accessibility_label(
                                                        t!("player.volume").into_owned(),
                                                    )
                                                    .size_full()
                                                    .child(
                                                        SliderTrack::new(&self.volume)
                                                            .size_full()
                                                            .cursor_pointer()
                                                            .child(
                                                                SliderIndicator::new(&self.volume)
                                                                    .relative()
                                                                    .size_full()
                                                                    .flex()
                                                                    .items_center()
                                                                    .with_spring(
                                                                        "player-volume-spring",
                                                                        SpringAnimation::new(
                                                                            SPRING_SILK,
                                                                        )
                                                                        .to(volume_target)
                                                                        .with_epsilon(0.004),
                                                                        move |el, t| {
                                                                            let c = t.clamp(0., 1.);
                                                                            let rail_h =
                                                                                4.0 + 1.5 * c;
                                                                            let thumb_d =
                                                                                (11. * c).max(0.);
                                                                            let fill_color = blend(
                                                                                fg.opacity(0.55),
                                                                                accent,
                                                                                c,
                                                                            );
                                                                            el.child(
                                                                                div()
                                                                                    .relative()
                                                                                    .w_full()
                                                                                    .h(sz(rail_h))
                                                                                    .rounded_full()
                                                                                    .bg(rail_color)
                                                                                    .overflow_hidden()
                                                                                    .child(
                                                                                        div()
                                                                                            .h_full()
                                                                                            .w(relative(
                                                                                                vol_fraction,
                                                                                            ))
                                                                                            .rounded_full()
                                                                                            .bg(fill_color),
                                                                                    ),
                                                                            )
                                                                            .when(
                                                                                thumb_d > 0.5,
                                                                                |d| {
                                                                                    d.child(
                                                                                        div()
                                                                                            .absolute()
                                                                                            .top(sz(
                                                                                                (24. - thumb_d)
                                                                                                    * 0.5,
                                                                                            ))
                                                                                            .left(
                                                                                                relative(
                                                                                                    vol_fraction,
                                                                                                ),
                                                                                            )
                                                                                            .ml(sz(
                                                                                                -thumb_d
                                                                                                    * 0.5,
                                                                                            ))
                                                                                            .size(
                                                                                                sz(thumb_d),
                                                                                            )
                                                                                            .rounded_full()
                                                                                            .bg(accent)
                                                                                            .opacity(c)
                                                                                            .shadow(vec![
                                                                                                BoxShadow {
                                                                                                    color: black()
                                                                                                        .opacity(
                                                                                                            0.18
                                                                                                                * c,
                                                                                                        ),
                                                                                                    offset: point(
                                                                                                        px(0.),
                                                                                                        sz(1.),
                                                                                                    ),
                                                                                                    blur_radius: sz(4.),
                                                                                                    spread_radius: px(0.),
                                                                                                    inset: false,
                                                                                                },
                                                                                            ]),
                                                                                    )
                                                                                },
                                                                            )
                                                                        },
                                                                    ),
                                                            ),
                                                    ),
                                            ),
                                    ),
                            ),
                    ),
            )
            // Overlaid top progress rail: flush at y = 0..2px (expands downward
            // to 4px on hover without shifting the bar's vertical balance).
            .child({
                let bounds_measure = progress_bounds.clone();
                let bounds_move = progress_bounds.clone();
                let motion_move = motion_state.clone();
                div()
                    .id("player-progress")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(sz(12.))
                    .on_hover(wire_hover(&motion_state, "progress"))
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
                        BaseSlider::new(&self.progress)
                            .disabled(!has_track)
                            .track_focus(&progress_focus.tab_stop(has_track))
                            .accessibility_label(t!("player.seek").into_owned())
                            .size_full()
                            .child(
                                SliderTrack::new(&self.progress)
                                    .disabled(!has_track)
                                    .size_full()
                                    .when(has_track, |d| d.cursor_pointer())
                                    .child(
                                        SliderIndicator::new(&self.progress)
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
                                                            .bg(rail_color)
                                                            .when(has_track, |d| {
                                                                d.child(
                                                                    div()
                                                                        .h_full()
                                                                        .w(relative(fraction))
                                                                        .rounded_r_full()
                                                                        .bg(accent),
                                                                )
                                                            })
                                                            .children(chapters.iter().filter_map(
                                                                |ch| {
                                                                    if ch.start_ms == 0
                                                                        || ch.start_ms >= dur_ms
                                                                    {
                                                                        return None;
                                                                    }
                                                                    let left = ch.start_ms as f32
                                                                        / dur_ms as f32;
                                                                    let color =
                                                                        if ch.start_ms <= pos_ms {
                                                                            tick_base
                                                                        } else {
                                                                            muted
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
                                                                },
                                                            )),
                                                    )
                                                    .children(chorus_ms.iter().filter_map(|time| {
                                                        let ms = time.saturating_add_signed(-lyric_offset);
                                                        if ms == 0 || ms >= dur_ms {
                                                            return None;
                                                        }
                                                        Some(div()
                                                            .absolute()
                                                            .left(relative(ms as f32 / dur_ms as f32))
                                                            .ml(sz(-3.))
                                                            .top(sz((rail_h - 6.) / 2.))
                                                            .size(sz(6.))
                                                            .rounded_full()
                                                            .bg(if ms <= pos_ms { tick_base } else { accent }))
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
                                                            .bg(muted)
                                                    }))
                                                    .when(has_track && thumb_d > 0.5, |d| {
                                                        d.child(
                                                            div()
                                                                .absolute()
                                                                .top(sz(rail_h * 0.5 - thumb_d * 0.5))
                                                                .left(relative(fraction))
                                                                .ml(sz(-thumb_d * 0.5))
                                                                .size(sz(thumb_d))
                                                                .rounded_full()
                                                                .bg(accent)
                                                                .opacity(c)
                                                                .shadow(vec![BoxShadow {
                                                                    color: accent
                                                                        .opacity(0.38 * c),
                                                                    offset: point(px(0.), px(0.)),
                                                                    blur_radius: sz(8.),
                                                                    spread_radius: px(0.),
                                                                    inset: false,
                                                                }]),
                                                        )
                                                    })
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
                            .child(
                                div()
                                    .min_w(sz(44.))
                                    .px(sz(6.))
                                    .h(sz(22.))
                                    .rounded(sz(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .whitespace_nowrap()
                                    .bg(preview_bg)
                                    .text_color(preview_fg)
                                    .text_size(sz(11.))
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
                                            pill.relative().top(sz(4. * (1. - c))).opacity(c)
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
            })
    }
}
