use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{ProviderId, Track};
use rust_i18n::t;

use super::super::MonoApp;
use super::super::lyrics::{BarCoverCell, measure_bar};
use super::super::motion::{SPRING_GLIDE, duration, out_quint};
use super::super::widgets::{BAR_COVER, album_link, blend, cover_image, cover_radius, lucide, own_icon, sz, zoom_inset};
use super::{ActionPillSpec, BarMotion, BarPalette, action_pill, wire_hover};
use crate::assets::own;
use crate::state::{AppState, NowTab, Route};

pub(super) struct MetaProps<'a> {
    pub(super) state: &'a Entity<AppState>,
    pub(super) app: &'a Entity<MonoApp>,
    pub(super) track: Option<&'a Track>,
    pub(super) palette: BarPalette,
    pub(super) motion_state: &'a Entity<Cell<BarMotion>>,
    pub(super) motion: BarMotion,
    pub(super) bar_cover_bounds: BarCoverCell,
    pub(super) cover_in_flight: bool,
    pub(super) show_lyrics: bool,
    pub(super) liked: bool,
    pub(super) like_count: Option<String>,
    pub(super) supports_comments: bool,
    pub(super) comment_count: Option<String>,
    pub(super) official: bool,
    pub(super) has_takeover: bool,
    pub(super) substitute: Option<(ProviderId, bool)>,
    pub(super) active_chapter: Option<String>,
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

fn track_anim_key(track: &Track) -> usize {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    track.key.hash(&mut h);
    h.finish() as usize
}

fn render_cover(props: &MetaProps<'_>, track: &Track, cx: &App) -> Stateful<Div> {
    let p = props.palette.p;
    let cover_w = BAR_COVER * (1.0 - p);
    let state = props.state.clone();
    let radius = cover_radius(BAR_COVER, cx);
    let cover_target = if props.motion.is_hovered("cover") {
        1.0
    } else {
        0.0
    };
    let show_lyrics = props.show_lyrics;
    let cover_in_flight = props.cover_in_flight;
    let bar_cover_bounds = props.bar_cover_bounds.clone();

    div()
        .id("now-cover")
        .flex_none()
        .w(sz(cover_w))
        .h(sz(BAR_COVER))
        .mr(sz(-12. * p))
        .opacity(1.0 - p)
        .relative()
        .cursor_pointer()
        .on_hover(wire_hover(props.motion_state, "cover"))
        .tooltip(|window, cx| Tooltip::new(t!("player.open_lyrics").to_string()).build(window, cx))
        .on_click(move |_, _, cx| {
            state.update(cx, |s, cx| {
                s.show_lyrics = !s.show_lyrics;
                cx.notify();
            })
        })
        .when(cover_in_flight, |d| d.opacity(0.))
        .child(
            div()
                .absolute()
                .when_some(track.album.cover_url.as_deref(), |d, url| {
                    d.child(cover_image(url, BAR_COVER, radius))
                })
                .with_spring(
                    "now-cover-spring",
                    SpringAnimation::new(SPRING_GLIDE)
                        .to(cover_target)
                        .with_epsilon(0.004),
                    move |el, h| {
                        let c = h.clamp(0., 1.);
                        let inset = zoom_inset(BAR_COVER * 0.02, c);
                        let arrow = if show_lyrics {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronUp
                        };
                        let overlay = div()
                            .absolute()
                            .inset_0()
                            .rounded(radius)
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(black().opacity(0.36 * c))
                            .text_color(white())
                            .opacity(c)
                            .child(Icon::new(arrow).size(sz(16.)));
                        el.left(inset)
                            .top(inset)
                            .size(sz(BAR_COVER) - inset * 2.)
                            .child(overlay)
                    },
                ),
        )
        .when(p == 0.0 && !cover_in_flight, |d| {
            d.child(measure_bar(bar_cover_bounds))
        })
}

fn render_track_info(props: &MetaProps<'_>, track: &Track) -> impl IntoElement {
    let pal = props.palette;
    let state_links = props.state.clone();
    let anim_key = track_anim_key(track);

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
                track,
                "now-title",
                track.name.replace(['\r', '\n'], " "),
                pal.primary,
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
                    now_artist_links(&state_links, track, pal.muted, pal.fg)
                        .when(props.active_chapter.is_some(), |d| d.max_w(relative(0.7))),
                )
                .when_some(props.active_chapter.clone(), |d, ch| {
                    let state_ch = state_links.clone();
                    let tip = t!("player.chapter_tooltip", title = ch).into_owned();
                    d.child(div().text_xs().text_color(pal.muted).flex_none().child("·"))
                        .child(
                            div()
                                .id("now-chapter")
                                .min_w_0()
                                .flex_1()
                                .text_xs()
                                .text_color(pal.primary.opacity(0.9))
                                .truncate()
                                .cursor_pointer()
                                .hover(|s| s.underline())
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .on_click(move |_, _, cx| {
                                    state_ch.update(cx, |s, cx| {
                                        s.show_lyrics = true;
                                        s.show_queue = false;
                                        s.now_tab = NowTab::Chapters;
                                        cx.notify();
                                    });
                                })
                                .child(ch),
                        )
                }),
        )
        .with_animation(
            ("bar-track-enter", anim_key),
            Animation::new(duration::ROW_ENTER).with_easing(out_quint),
            |el, t| el.top(sz(5. * (1. - t))).opacity(t),
        )
}

fn render_substitute_badge(
    track: &Track,
    substitute: Option<(ProviderId, bool)>,
    pal: BarPalette,
) -> Option<Stateful<Div>> {
    substitute.map(|(actual, preview)| {
        let original = track.key.provider.name();
        let label = t!("player.actual_source", provider = actual.name());
        let tip = if preview {
            t!("player.substitute_preview", provider = original)
        } else {
            t!("player.substitute_unavailable", provider = original)
        }
        .into_owned();
        let details = tip.clone();
        let title = label.clone();
        div()
            .id("now-substitute-source")
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                let details = details.clone();
                let label = title.clone();
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog.title(label.clone()).w(sz(380.)).child(details.clone())
                });
            })
            .flex_none()
            .rounded_full()
            .px_2()
            .py_0p5()
            .bg(pal.hover_pill)
            .text_xs()
            .text_color(pal.fg)
            .child(label)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
    })
}

fn render_more_menu(props: &MetaProps<'_>, track: &Track) -> impl IntoElement {
    let t_more = track.clone();
    let app_more = props.app.clone();
    let state_more = props.state.clone();
    let pid = t_more.key.provider;
    let has_album = !t_more.album.id.is_empty();
    let first_artist = t_more
        .artists
        .first()
        .filter(|a| !a.id.is_empty())
        .cloned();
    let has_takeover = props.has_takeover;
    let official = props.official;

    Button::new("more-now")
        .ghost()
        .small()
        .rounded_full()
        .size(sz(30.))
        .text_color(props.palette.fg.opacity(0.78))
        .icon(lucide("ellipsis"))
        .tooltip(t!("player.more"))
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
            {
                let app = app_more.clone();
                let track = t_more.clone();
                menu = menu.item(
                    PopupMenuItem::new(t!("player.add_to_playlist"))
                        .icon(lucide("list-music"))
                        .on_click(move |_, window, cx| {
                            let track = track.clone();
                            app.update(cx, |this, cx| {
                                this.open_add_to_playlist(track, window, cx)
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
                            app.update(cx, |this, cx| this.open_signal_path_dialog(window, cx));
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
                                this.open_track_properties(track, window, cx)
                            });
                        }),
                );
            }
            if has_takeover {
                let state = state_more.clone();
                menu = menu.item(
                    PopupMenuItem::new(t!("signal_path.use_online"))
                        .icon(lucide("refresh-cw"))
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| s.play_original_online_stream(cx));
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
                            state.update(cx, |s, cx| s.navigate(Route::Album(pid, id), cx));
                        }),
                );
            }
            if let Some(artist) = first_artist.clone() {
                let state = state_more.clone();
                let artist_id = artist.id;
                menu = menu.item(
                    PopupMenuItem::new(t!("player.view_artist", name = artist.name))
                        .icon(lucide("mic-vocal"))
                        .on_click(move |_, _, cx| {
                            let id = artist_id.clone();
                            state.update(cx, |s, cx| s.navigate(Route::Artist(pid, id), cx));
                        }),
                );
            }
            menu
        })
}

fn render_left_actions(props: &MetaProps<'_>, track: &Track) -> Div {
    let pal = props.palette;
    let liked = props.liked;
    let like_rest_bg = if liked {
        pal.active_tint
    } else {
        transparent_black()
    };
    let like_hover_bg = if liked {
        blend(pal.primary.opacity(0.16), white().opacity(0.20), pal.p)
    } else {
        pal.hover_pill
    };
    let state_like = props.state.clone();
    let motion_like = props.motion_state.clone();
    let state_comments = props.state.clone();
    let t_like = track.clone();

    h_flex()
        .items_center()
        .flex_none()
        .gap_1()
        .when(!props.show_lyrics, |d| {
            d.ml_1().child(action_pill(
                ActionPillSpec {
                    id: "like-now",
                    icon: if liked {
                        own_icon(own::HEART_FILL)
                    } else {
                        Icon::new(IconName::Heart)
                    },
                    count: props.like_count.clone(),
                    icon_color: if liked {
                        pal.accent
                    } else {
                        pal.fg.opacity(0.78)
                    },
                    count_color: if liked {
                        pal.accent.opacity(0.92)
                    } else {
                        pal.muted
                    },
                    rest_bg: like_rest_bg,
                    hover_bg: like_hover_bg,
                    halo: Some((props.motion.like_pulse, pal.accent)),
                    tooltip_text: if liked {
                        t!("player.unlike").to_string()
                    } else {
                        t!("player.like").to_string()
                    },
                    motion_state: props.motion_state,
                    motion: props.motion,
                },
                move |_, _, cx| {
                    motion_like.update(cx, |m, cx| {
                        let mut cur = m.get();
                        cur.like_pulse = cur.like_pulse.wrapping_add(1);
                        m.set(cur);
                        cx.notify();
                    });
                    state_like.update(cx, |s, cx| s.toggle_like(&t_like, cx))
                },
            ))
        })
        .when(props.supports_comments && !props.show_lyrics, |d| {
            d.child(action_pill(
                ActionPillSpec {
                    id: "comments",
                    icon: lucide("message-square"),
                    count: props.comment_count.clone(),
                    icon_color: pal.fg.opacity(0.78),
                    count_color: pal.muted,
                    rest_bg: transparent_black(),
                    hover_bg: pal.hover_pill,
                    halo: None,
                    tooltip_text: t!("player.comments").to_string(),
                    motion_state: props.motion_state,
                    motion: props.motion,
                },
                move |_, _, cx| state_comments.update(cx, |s, cx| s.toggle_comments(cx)),
            ))
        })
        .child(render_more_menu(props, track))
}

/// Left section: tightly grouped track identity + actions.
pub(super) fn render_meta(props: MetaProps<'_>, cx: &App) -> Div {
    let pal = props.palette;
    let base = h_flex()
        .flex_1()
        .min_w_0()
        .justify_start()
        .gap_3()
        .items_center();

    if let Some(track) = props.track {
        let source_badge = render_substitute_badge(track, props.substitute, pal);
        let actions = render_left_actions(&props, track);
        base.when(pal.p < 1.0, |this| this.child(render_cover(&props, track, cx)))
            .when(!props.show_lyrics, |this| {
                this.child(render_track_info(&props, track))
            })
            .children(source_badge)
            .child(actions)
    } else {
        base.child(div().size(sz(BAR_COVER))).child(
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
                        .text_color(pal.muted)
                        .truncate()
                        .child(t!("player.choose_track")),
                ),
        )
    }
}
