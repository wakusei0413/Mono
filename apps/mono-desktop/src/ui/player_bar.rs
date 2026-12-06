use super::widgets::lucide;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_audio::{OutputMode, PlaybackState};
use mono_core::{PlayMode, Quality, ReplayGainMode, format_duration};
use rust_i18n::t;

/// An icon button with a small counter at its top-right, like "100w+".
fn with_count(count: Option<String>, color: Hsla, button: impl IntoElement) -> impl IntoElement {
    // In the layout flow (not absolute), so it reserves its own width.
    h_flex()
        .items_start()
        .child(button)
        .when_some(count, |d, n| {
            d.child(
                div()
                    .mt(sz(-2.))
                    .ml(sz(-6.))
                    .mr(sz(4.))
                    .text_size(sz(10.))
                    .text_color(color)
                    .whitespace_nowrap()
                    .child(n),
            )
        })
}

fn quality_menu_label(q: Quality) -> String {
    match q {
        Quality::Standard => t!("player.quality_standard").into_owned(),
        Quality::Higher => t!("player.quality_higher").into_owned(),
        Quality::Lossless => t!("player.quality_lossless").into_owned(),
        Quality::HiRes => t!("player.quality_hires").into_owned(),
    }
}

const SPEED_PRESETS: &[f32] = &[0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

fn format_speed(speed: f32) -> String {
    if (speed * 2.0).fract().abs() < 0.01 {
        format!("{speed:.1}x")
    } else {
        format!("{speed:.2}x")
    }
}

use super::MonoApp;
use super::widgets::{album_link, artist_links, cover, icon_button, own_icon, sz};
use crate::assets::own;

pub fn player_bar_height() -> Pixels {
    sz(80.)
}

/// Linear blend of two colors (in RGB space), `t` in 0..=1.
fn blend(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let l = |x: f32, y: f32| x + (y - x) * t;
    Hsla::from(Rgba {
        r: l(a.r, b.r),
        g: l(a.g, b.g),
        b: l(a.b, b.b),
        a: l(a.a, b.a),
    })
}

impl MonoApp {
    pub(super) fn render_player_bar(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let s = self.state.read(cx);
        let track = s.current_track().cloned();
        let status = s.status.clone();
        let mode = s.settings.mode;
        let quality = s.settings.quality;
        let speed = s.settings.speed;
        // Show what is actually playing; fall back to the chosen quality.
        let shown_quality = s.stream_quality.unwrap_or(quality);
        // Official players (Spotify) pick the quality themselves.
        let official = s.on_official_player();
        let sleep = s.sleep;
        let sleep_left = s.sleep_remaining();
        let rg_mode = s.settings.replay_gain_mode;
        let signal_path = status.signal_path.clone();
        let takeover = s.current_takeover.clone();
        let mini_open = self.is_mini_open();
        let desktop_lyrics_open = self.is_desktop_lyrics_open();
        let desktop_lyrics_locked = self.is_desktop_lyrics_locked();
        // Qualities this song can't be played at are greyed out up front.
        let playable = s.track_qualities.clone();
        let volume = s.settings.volume;
        let liked = track.as_ref().is_some_and(|t| s.is_liked(t));
        let show_lyrics = s.show_lyrics;
        let show_queue = s.show_queue;
        let comments_open = s.show_lyrics && s.now_tab == crate::state::NowTab::Comments;
        let supports_comments = track.as_ref().is_some_and(|t| {
            s.provider_caps(t.key.provider)
                .has(mono_core::Capability::Comments)
        });
        // Superscript counters, as in NetEase: "100w+" red hearts, "1w+" comments.
        let like_count = s.like_count.clone();
        let comment_count = s
            .comments
            .ready()
            .map(|c| mono_core::format_compact(c.total));
        let has_track = track.is_some();
        let chapters = s.chapters.clone();
        let pos_ms = status.position.as_millis() as u64;
        let dur_ms = status.duration.as_millis() as u64;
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
        let cover_in_flight = self.lyrics_anim.is_some();
        let bar_cover_bounds = self.bar_cover_bounds.clone();
        // 0 = normal bar, 1 = fully immersed in the lyrics page.
        let p = self.lyrics_progress;
        let fg = blend(theme.foreground, white(), p);
        let muted = blend(theme.muted_foreground, white().opacity(0.62), p);
        let border = theme.border.opacity(1.0 - p);

        let mode_icon = match mode {
            PlayMode::RepeatAll => lucide("repeat"),
            PlayMode::RepeatOne => lucide("repeat-1"),
            PlayMode::Shuffle => lucide("shuffle"),
        };
        let volume_icon = match volume {
            v if v <= 0.001 => lucide("volume-x"),
            v if v < 0.5 => lucide("volume-1"),
            _ => lucide("volume-2"),
        };

        v_flex()
            .w_full()
            .flex_none()
            .bg(theme.background.opacity(1.0 - p))
            .border_t_1()
            .border_color(border)
            .text_color(fg)
            // Thin progress slider across the full width, with chapter ticks when available.
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(sz(10.))
                    .mt(sz(-6.))
                    .px_0()
                    .child(Slider::new(&self.progress).disabled(!has_track))
                    .when(has_track && dur_ms > 0 && !chapters.is_empty(), |d| {
                        d.children(chapters.iter().filter_map(|ch| {
                            if ch.start_ms == 0 || ch.start_ms >= dur_ms {
                                return None;
                            }
                            let frac = (ch.start_ms as f32 / dur_ms as f32).clamp(0.0, 1.0);
                            let passed = ch.start_ms <= pos_ms;
                            let tick_color = if passed {
                                if p > 0.0 {
                                    white().opacity(0.85)
                                } else {
                                    theme.background.opacity(0.9)
                                }
                            } else {
                                muted.opacity(0.65)
                            };
                            Some(
                                div()
                                    .absolute()
                                    .left(relative(frac))
                                    .top(sz(2.))
                                    .w(sz(2.))
                                    .h(sz(6.))
                                    .rounded_full()
                                    .bg(tick_color),
                            )
                        }))
                    }),
            )
            .child(
                h_flex()
                    .h(player_bar_height() - sz(6.))
                    .px_5()
                    .gap_4()
                    .items_center()
                    // Left: now playing
                    .child(
                        h_flex()
                            .w(sz(330.))
                            .flex_none()
                            .gap_3()
                            .items_center()
                            .when_some(track.clone(), |this, t| {
                                // In the lyrics page the big artwork is shown, so the
                                // small cover collapses and the title slides left.
                                let cover_w = 52. * (1.0 - p);
                                let state = state.clone();
                                let state_like = state.clone();
                                let state_comments = state.clone();
                                let state_links = state.clone();
                                let state_more = state.clone();
                                let app_more = app.clone();
                                let t_like = t.clone();
                                let t_more = t.clone();
                                this.child(
                                    div()
                                        .id("now-cover")
                                        .flex_none()
                                        .w(sz(cover_w))
                                        .mr(sz(-12. * p))
                                        .overflow_hidden()
                                        .opacity(1.0 - p)
                                        .relative()
                                        .group("now-cover")
                                        .cursor_pointer()
                                        .rounded_md()
                                        .tooltip(|window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(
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
                                        // Hidden while it "flies" to/from the lyrics page.
                                        .when(cover_in_flight, |d| d.opacity(0.))
                                        .child(cover(
                                            t.album.cover_url.as_deref(),
                                            super::widgets::BAR_COVER,
                                            cx,
                                        ))
                                        .child(
                                            div()
                                                .absolute()
                                                .inset_0()
                                                .rounded(sz(6.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .bg(black().opacity(0.35))
                                                .text_color(white())
                                                .invisible()
                                                .group_hover("now-cover", |d| d.visible())
                                                .child(Icon::new(if show_lyrics {
                                                    IconName::ChevronDown
                                                } else {
                                                    IconName::ChevronUp
                                                })),
                                        )
                                        // Record the resting position for the cover flight.
                                        .when(p == 0.0 && !cover_in_flight, |d| {
                                            d.child(super::lyrics::measure_bar(
                                                bar_cover_bounds.clone(),
                                            ))
                                        }),
                                )
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .flex_1()
                                        .gap_0p5()
                                        // Title -> album page, artist -> artist page.
                                        .child(
                                            album_link(
                                                &state_links,
                                                &t,
                                                "now-title",
                                                t.name.clone(),
                                                theme.primary,
                                            )
                                            .text_sm(),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_1p5()
                                                .items_center()
                                                .min_w_0()
                                                .child(div().text_xs().flex_none().child(
                                                    artist_links(&state_links, &t, muted, fg),
                                                ))
                                                .when_some(active_chapter.clone(), |d, ch| {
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
                                                            .text_color(theme.primary.opacity(0.9))
                                                            .truncate()
                                                            .cursor_pointer()
                                                            .hover(|s| s.underline())
                                                            .tooltip(move |window, cx| {
                                                                gpui_kit::component::tooltip::Tooltip::new(
                                                                    tip.clone(),
                                                                )
                                                                .build(window, cx)
                                                            })
                                                            .on_click(move |_, _, cx| {
                                                                state_ch.update(cx, |s, cx| {
                                                                    s.show_lyrics = true;
                                                                    s.show_queue = false;
                                                                    s.now_tab =
                                                                        crate::state::NowTab::Chapters;
                                                                    cx.notify();
                                                                });
                                                            })
                                                            .child(ch),
                                                    )
                                                }),
                                        ),
                                )
                                .child(with_count(
                                    like_count.clone(),
                                    muted,
                                    icon_button(
                                        "like-now",
                                        if liked {
                                            own_icon(own::HEART_FILL)
                                        } else {
                                            Icon::new(IconName::Heart)
                                        },
                                        if liked { theme.primary } else { fg },
                                        fg,
                                        move |_, _, cx| {
                                            state_like
                                                .update(cx, |s, cx| s.toggle_like(&t_like, cx))
                                        },
                                    )
                                    .tooltip(
                                        move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(if liked {
                                                t!("player.unlike").to_string()
                                            } else {
                                                t!("player.like").to_string()
                                            })
                                            .build(window, cx)
                                        },
                                    ),
                                ))
                                .when(supports_comments, |d| {
                                    d.child(with_count(
                                        comment_count.clone(),
                                        muted,
                                        icon_button(
                                            "comments",
                                            lucide("message-square"),
                                            if comments_open { theme.primary } else { fg },
                                            fg,
                                            move |_, _, cx| {
                                                state_comments
                                                    .update(cx, |s, cx| s.toggle_comments(cx))
                                            },
                                        )
                                        .tooltip(
                                            |window, cx| {
                                                gpui_kit::component::tooltip::Tooltip::new(
                                                    t!("player.comments").to_string(),
                                                )
                                                .build(window, cx)
                                            },
                                        ),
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
                                        .text_color(fg)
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
                                                        PopupMenuItem::new(t!("signal_path.title"))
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
                                                        PopupMenuItem::new(t!("properties.title"))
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
                                                                s.play_original_online_stream(cx)
                                                            });
                                                        }),
                                                    );
                                                }
                                                if has_album || first_artist.is_some() {
                                                    menu = menu.item(PopupMenuItem::separator());
                                                }
                                                if has_album {
                                                    let state = state_more.clone();
                                                    let album_id = t_more.album.id.clone();
                                                    menu = menu.item(
                                                        PopupMenuItem::new(t!("player.view_album"))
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
                                })
                            })
                            .when(!has_track, |this| {
                                this.child(
                                    div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(t!("player.brand")),
                                )
                            }),
                    )
                    // Center: transport controls
                    .child(
                        h_flex()
                            .flex_1()
                            .justify_center()
                            .gap_3()
                            .items_center()
                            .child(
                                Button::new("mode")
                                    .ghost()
                                    .text_color(fg)
                                    .icon(mode_icon)
                                    .tooltip(mode.label())
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.cycle_mode(cx))
                                    }),
                            )
                            .child(
                                Button::new("skip-back-15")
                                    .ghost()
                                    .small()
                                    .text_color(muted)
                                    .icon(lucide("rotate-ccw"))
                                    .disabled(!has_track)
                                    .tooltip(t!("player.skip_back_15"))
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.skip_by(-15, cx))
                                    }),
                            )
                            .child(
                                Button::new("prev")
                                    .ghost()
                                    .text_color(fg)
                                    .icon(own_icon(own::PREV))
                                    .disabled(!has_track)
                                    .tooltip(t!("player.previous"))
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.previous(cx))
                                    }),
                            )
                            .child(
                                div()
                                    .id("play")
                                    .size(sz(48.))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(theme.primary)
                                    .text_color(theme.primary_foreground)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.primary_hover))
                                    .active(|s| s.bg(theme.primary_active))
                                    .tooltip(|window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(
                                            t!("player.play_pause").to_string(),
                                        )
                                        .build(window, cx)
                                    })
                                    .child(if playing && !loading {
                                        own_icon(own::PAUSE).size_5()
                                    } else if loading {
                                        Icon::new(IconName::LoaderCircle).size_5()
                                    } else {
                                        own_icon(own::PLAY).size_5()
                                    })
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.toggle_play(cx))
                                    }),
                            )
                            .child(
                                Button::new("next")
                                    .ghost()
                                    .text_color(fg)
                                    .icon(own_icon(own::NEXT))
                                    .disabled(!has_track)
                                    .tooltip(t!("player.next"))
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.next(cx))
                                    }),
                            )
                            .child(
                                Button::new("skip-fwd-15")
                                    .ghost()
                                    .small()
                                    .text_color(muted)
                                    .icon(lucide("rotate-cw"))
                                    .disabled(!has_track)
                                    .tooltip(t!("player.skip_fwd_15"))
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.skip_by(15, cx))
                                    }),
                            )
                            .child(
                                Button::new("queue")
                                    .ghost()
                                    .text_color(if show_queue { theme.primary } else { fg })
                                    .icon(lucide("list-music"))
                                    .tooltip(t!("player.queue"))
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| state.update(cx, |s, cx| s.toggle_queue(cx))
                                    }),
                            ),
                    )
                    // Right: time, signal path, speed, quality, lyrics, volume
                    .child(
                        h_flex()
                            .w(sz(410.))
                            .flex_none()
                            .justify_end()
                            .gap_1p5()
                            .items_center()
                            .child(div().text_xs().text_color(muted).child(format!(
                                "{} / {}",
                                format_duration(status.position.as_millis() as u64),
                                format_duration(status.duration.as_millis() as u64)
                            )))
                            .when(!official && has_track, |d| {
                                let badge_text = super::track_properties::signal_path_short_badge(
                                    &signal_path,
                                    takeover.as_ref(),
                                );
                                let highlight = if signal_path.bit_perfect || takeover.is_some() {
                                    Some(theme.success)
                                } else if signal_path.output_mode == OutputMode::WasapiExclusive
                                    || signal_path.eq_active
                                {
                                    Some(hsla(211. / 360., 0.85, 0.52, 1.0))
                                } else {
                                    None
                                };
                                let tip = if signal_path.bit_perfect {
                                    t!("signal_path.bar_tip_bit_perfect").into_owned()
                                } else if takeover.is_some() {
                                    t!("signal_path.bar_tip_takeover").into_owned()
                                } else {
                                    t!("signal_path.bar_tip").into_owned()
                                };
                                d.child(
                                    Button::new("signal-path")
                                        .outline()
                                        .xsmall()
                                        .icon(lucide("activity"))
                                        .label(badge_text)
                                        .text_color(highlight.unwrap_or(muted))
                                        .when(p > 0.0, |b| {
                                            b.bg(transparent_black()).border_color(
                                                highlight
                                                    .map(|c| c.opacity(0.8))
                                                    .unwrap_or_else(|| muted.opacity(0.6)),
                                            )
                                        })
                                        .tooltip(tip)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_signal_path_dialog(window, cx);
                                        })),
                                )
                            })
                            .when(!official, |d| {
                                let state = state.clone();
                                let active_speed = (speed - 1.0).abs() >= 0.01;
                                d.child(
                                    Button::new("speed")
                                        .outline()
                                        .xsmall()
                                        .text_color(if active_speed { theme.primary } else { muted })
                                        .when(p > 0.0, |b| {
                                            b.bg(transparent_black()).border_color(if active_speed {
                                                theme.primary.opacity(0.8)
                                            } else {
                                                muted.opacity(0.6)
                                            })
                                        })
                                        .label(format_speed(speed))
                                        .tooltip(t!("player.speed"))
                                        .dropdown_menu_with_anchor(
                                            Anchor::BottomRight,
                                            move |menu, _, _| {
                                                SPEED_PRESETS.iter().fold(menu, |menu, &sp| {
                                                    let state = state.clone();
                                                    menu.item(
                                                        PopupMenuItem::new(format_speed(sp))
                                                            .checked((sp - speed).abs() < 0.01)
                                                            .on_click(move |_, _, cx| {
                                                                state.update(cx, |s, cx| {
                                                                    s.set_speed(sp, cx)
                                                                })
                                                            }),
                                                    )
                                                })
                                            },
                                        ),
                                )
                            })
                            .when(!official, |d| {
                                let state = state.clone();
                                d.child(
                                    Button::new("quality")
                                        .outline()
                                        .xsmall()
                                        .text_color(muted)
                                        // In the lyrics page the bar is transparent; keep the
                                        // badge transparent too instead of a white chip.
                                        .when(p > 0.0, |b| {
                                            b.bg(transparent_black())
                                                .border_color(muted.opacity(0.6))
                                        })
                                        .label(shown_quality.label())
                                        .tooltip(t!("player.quality"))
                                        .dropdown_menu_with_anchor(
                                            Anchor::BottomRight,
                                            move |menu, _, _| {
                                                let playable = playable.clone();
                                                Quality::ALL.iter().rev().fold(menu, |menu, &q| {
                                                    let state = state.clone();
                                                    menu.item(
                                                        PopupMenuItem::new(quality_menu_label(q))
                                                            .checked(q == quality)
                                                            .disabled(
                                                                playable.as_ref().is_some_and(
                                                                    |a| !a.contains(&q),
                                                                ),
                                                            )
                                                            .on_click(move |_, _, cx| {
                                                                state.update(cx, |s, cx| {
                                                                    s.set_quality(q, cx)
                                                                })
                                                            }),
                                                    )
                                                })
                                            },
                                        ),
                                )
                            })
                            // Sleep timer and volume normalization.
                            .child({
                                use crate::state::SleepTimer;
                                let state = state.clone();
                                let active = sleep != SleepTimer::Off;
                                Button::new("sleep")
                                    .ghost()
                                    .xsmall()
                                    .text_color(if active { theme.primary } else { fg })
                                    .icon(lucide(if active { "moon" } else { "timer" }))
                                    .when_some(sleep_left, |b, left| {
                                        b.label(format_duration(left.as_millis() as u64))
                                    })
                                    .tooltip(t!("sleep.menu"))
                                    .dropdown_menu_with_anchor(
                                        Anchor::BottomRight,
                                        move |menu, _, _| {
                                            // `None` minutes: after this track; `Some(0)`: off.
                                            let item = |label: String, checked: bool, minutes: Option<u64>| {
                                                let state = state.clone();
                                                PopupMenuItem::new(label).checked(checked).on_click(
                                                    move |_, _, cx| {
                                                        let timer = match minutes {
                                                            Some(0) => SleepTimer::Off,
                                                            Some(m) => SleepTimer::At(
                                                                std::time::Instant::now()
                                                                    + std::time::Duration::from_secs(m * 60),
                                                            ),
                                                            None => SleepTimer::AfterTrack,
                                                        };
                                                        state.update(cx, |s, cx| {
                                                            s.set_sleep_timer(timer, cx)
                                                        })
                                                    },
                                                )
                                            };
                                            let mut menu = menu.label(t!("sleep.title")).item(item(
                                                t!("sleep.off").into_owned(),
                                                sleep == SleepTimer::Off,
                                                Some(0),
                                            ));
                                            for m in [15u64, 30, 45, 60, 90] {
                                                menu = menu.item(item(
                                                    t!("sleep.minutes", minutes = m).into_owned(),
                                                    false,
                                                    Some(m),
                                                ));
                                            }
                                            let mut menu = menu
                                                .item(item(
                                                    t!("sleep.after_track").into_owned(),
                                                    sleep == SleepTimer::AfterTrack,
                                                    None,
                                                ))
                                                .separator()
                                                .label(t!("settings.replay_gain"));
                                            for mode in ReplayGainMode::ALL {
                                                let rg_state = state.clone();
                                                let label =
                                                    super::track_properties::replay_gain_mode_label(
                                                        mode,
                                                    );
                                                menu = menu.item(
                                                    PopupMenuItem::new(label)
                                                        .checked(rg_mode == mode)
                                                        .on_click(move |_, _, cx| {
                                                            rg_state.update(cx, |s, cx| {
                                                                s.set_replay_gain_mode(mode, cx)
                                                            })
                                                        }),
                                                );
                                            }
                                            menu
                                        },
                                    )
                            })
                            .child(
                                Button::new("desktop-lyrics")
                                    .ghost()
                                    .xsmall()
                                    .text_color(if desktop_lyrics_open {
                                        theme.primary
                                    } else {
                                        fg
                                    })
                                    .icon(lucide(if desktop_lyrics_locked {
                                        "lock"
                                    } else {
                                        "captions"
                                    }))
                                    .tooltip(if desktop_lyrics_locked {
                                        t!("desktop_lyrics.toggle_unlock")
                                    } else {
                                        t!("desktop_lyrics.toggle")
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.on_desktop_lyrics_bar_click(cx);
                                    })),
                            )
                            .child(
                                Button::new("mini-player")
                                    .ghost()
                                    .xsmall()
                                    .text_color(if mini_open { theme.primary } else { fg })
                                    .icon(lucide("picture-in-picture-2"))
                                    .tooltip(t!("mini.toggle"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_mini_player(cx);
                                    })),
                            )
                            .child(
                                Button::new("mute")
                                    .ghost()
                                    .text_color(fg)
                                    .icon(volume_icon)
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| {
                                            state.update(cx, |s, cx| {
                                                let v =
                                                    if s.settings.volume > 0.0 { 0.0 } else { 0.8 };
                                                s.set_volume(v, cx)
                                            })
                                        }
                                    }),
                            )
                            .child(div().w(sz(90.)).child(Slider::new(&self.volume))),
                    ),
            )
    }
}
