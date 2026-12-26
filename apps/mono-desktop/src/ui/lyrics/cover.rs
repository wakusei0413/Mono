use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::Track;
use rust_i18n::t;

use super::super::MonoApp;
use super::super::comments::group_digits;
use super::super::crystal_cover::CrystalCoverView;
use super::super::motion::{PixelGrid, lerp};
use super::super::widgets::{
    BAR_COVER, album_link, artist_links, cover_image, cover_radius, lucide, own_icon, scale, sz,
};
use super::{BIG_COVER, BoundsCell};
use crate::assets::own;
use crate::state::{AppState, NowTab};

/// Stage-to-cover scale ratio for the large 3D crystal on the now-playing page.
const LYRICS_CRYSTAL_SCALE: f32 = 1.44 * crate::gpu_fx::CRYSTAL_OVERSCAN;

pub(super) fn crystal_track_key(key: &mono_core::TrackKey) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

pub(super) fn crystal_stage(cover_size: f32) -> u32 {
    (cover_size * LYRICS_CRYSTAL_SCALE).round() as u32
}

pub(super) fn flat_artwork(url: Option<&str>, radius: Pixels, large_opacity: f32) -> Div {
    div()
        .relative()
        .rounded(radius)
        .overflow_hidden()
        .when_some(url, |d, url| {
            d.child(cover_image(url, BAR_COVER, radius)).child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(large_opacity)
                    .child(cover_image(url, BIG_COVER, radius)),
            )
        })
}

/// The artwork travelling between the player bar and the lyrics page
/// while the page slides (shared-element transition).
pub(super) fn render_cover_flight(
    app: &MonoApp,
    progress: f32,
    window: &Window,
    cx: &App,
) -> Option<AnyElement> {
    let (mut from, height_then) = app.lyrics_overlay.bar_cover_bounds.get()?;
    from.origin.y += window.viewport_size().height - height_then;
    let to = app.lyrics_overlay.cover_bounds.get()?;

    let state = app.state.read(cx);
    let track = state.current_track()?;
    let url = track.album.cover_url.as_deref();
    let to_cover = to.size.width.as_f32() / scale();
    let from_radius = cover_radius(BAR_COVER, cx);
    let to_radius = cover_radius(to_cover, cx);
    let radius = px(lerp(from_radius.as_f32(), to_radius.as_f32(), progress));
    let x = lerp(from.origin.x.as_f32(), to.origin.x.as_f32(), progress);
    let y = lerp(from.origin.y.as_f32(), to.origin.y.as_f32(), progress);
    let size = lerp(from.size.width.as_f32(), to.size.width.as_f32(), progress);

    // Carry the flat cover most of the way. Only introduce the crystal near
    // the large endpoint, so reversing the spring also reverses the handoff.
    let crystal = if progress > 0.65 && state.settings.theme.advanced_visual_effects {
        app.lyrics_overlay
            .scroll
            .crystal_cover
            .as_ref()
            .and_then(|entity| {
                entity
                    .read(cx)
                    .rendered_frame(crystal_track_key(&track.key), url)
            })
    } else {
        None
    };
    let t = ((progress - 0.65) / 0.35).clamp(0., 1.);
    let mix = if crystal.is_some() {
        t * t * (3. - 2. * t)
    } else {
        0.
    };
    let to_w = to.size.width.as_f32();
    if to_w <= 0.0 {
        return None;
    }
    let stage = px(size * sz(crystal_stage(to_cover) as f32).as_f32() / to_w);
    let inset = (stage - px(size)) * 0.5;

    Some(
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .size(px(size))
            .child(
                flat_artwork(url, radius, progress)
                    .size_full()
                    .opacity(1. - mix),
            )
            .when_some(crystal, |d, frame| {
                d.child(
                    img(frame)
                        .absolute()
                        .left(-inset)
                        .top(-inset)
                        .size(stage)
                        .object_fit(ObjectFit::Contain)
                        .opacity(mix),
                )
            })
            .into_any_element(),
    )
}

pub(super) struct LeftColumnProps<'a> {
    pub(super) state: &'a Entity<AppState>,
    pub(super) track: &'a Track,
    pub(super) ink: Hsla,
    pub(super) accent: Hsla,
    pub(super) vw: Pixels,
    pub(super) left_col_w: Pixels,
    pub(super) horizontal_inset: Pixels,
    pub(super) top_gap: Pixels,
    pub(super) bottom_gap: Pixels,
    pub(super) compact_left: bool,
    pub(super) cover_size: f32,
    pub(super) slide: f32,
    pub(super) progress: f32,
    pub(super) offset: Pixels,
    pub(super) in_flight: bool,
    pub(super) crystal_ready: bool,
    pub(super) lyrics_crystal: Option<(f32, Entity<CrystalCoverView>)>,
    pub(super) cover_cell: BoundsCell,
    pub(super) grid: PixelGrid,
    pub(super) liked: bool,
    pub(super) like_count: Option<String>,
    pub(super) supports_comments: bool,
    pub(super) comment_total: Option<u64>,
    pub(super) active_tab: NowTab,
    pub(super) active_chapter_title: Option<String>,
}

/// Optically centered artwork + aligned track title / artist·album / like & comments actions.
pub(super) fn render_left_column(props: LeftColumnProps<'_>, cx: &App) -> Div {
    let LeftColumnProps {
        state,
        track,
        ink,
        accent,
        vw,
        left_col_w,
        horizontal_inset,
        top_gap,
        bottom_gap,
        compact_left,
        cover_size,
        slide,
        progress,
        offset,
        in_flight,
        crystal_ready,
        lyrics_crystal,
        cover_cell,
        grid,
        liked,
        like_count,
        supports_comments,
        comment_total,
        active_tab,
        active_chapter_title,
    } = props;

    let cover_url = track.album.cover_url.as_deref();
    let cover_cell_snap = cover_cell.clone();

    let artwork_slot = div()
        .relative()
        .size(left_col_w)
        .when(in_flight, |d| d.opacity(0.))
        .when(!crystal_ready, |d| {
            d.child(flat_artwork(cover_url, cover_radius(cover_size, cx), 1.).size_full())
        })
        .when_some(lyrics_crystal, |d, (stage_px, crystal)| {
            // Snap the crystal stage origin and extent onto the
            // physical pixel grid so it maps 1:1 with zero
            // fractional-DPI resampling at rest.
            let s = scale();
            let slot = grid.centered(left_col_w.as_f32() * 0.5, stage_px * s);
            let (origin_dx, origin_dy) = if progress >= 1.0 && slide == 0.0 {
                cover_cell_snap
                    .get()
                    .map(|b| {
                        let ox = b.origin.x.as_f32();
                        let oy = b.origin.y.as_f32();
                        (grid.snap(ox) - ox, grid.snap(oy) - oy)
                    })
                    .unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            let left = px(slot.origin + origin_dx);
            let top = px(slot.origin + origin_dy);
            d.child(div().absolute().left(left).top(top).child(crystal))
        })
        // Record the resting position (minus the slide offset).
        .child(
            canvas(
                move |b, _, _| {
                    cover_cell.set(Some(Bounds {
                        origin: point(b.origin.x, b.origin.y - offset),
                        size: b.size,
                    }))
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );

    let state_like = state.clone();
    let track_like = track.clone();

    let like_btn = div()
        .id("np-like")
        .h(if compact_left { sz(28.) } else { sz(34.) })
        .min_w(if compact_left { sz(32.) } else { sz(36.) })
        .px(if compact_left { sz(6.) } else { sz(8.) })
        .mr(if compact_left { sz(-6.) } else { sz(-8.) })
        .gap(if compact_left { sz(4.) } else { sz(5.) })
        .when(compact_left, |d| d.text_xs())
        .when(!compact_left, |d| d.text_sm())
        .font_semibold()
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(if liked { accent } else { ink.opacity(0.82) })
        .hover(|s| {
            s.bg(ink.opacity(0.10))
                .text_color(if liked { accent } else { ink })
        })
        .tooltip(move |window, cx| {
            Tooltip::new(
                if liked {
                    t!("player.unlike")
                } else {
                    t!("player.like")
                }
                .to_string(),
            )
            .build(window, cx)
        })
        .on_click(move |_, _, cx| state_like.update(cx, |s, cx| s.toggle_like(&track_like, cx)))
        .child(
            if liked {
                own_icon(own::HEART_FILL)
            } else {
                Icon::new(IconName::Heart)
            }
            .size(if compact_left { sz(16.) } else { sz(19.) }),
        )
        .when_some(like_count, |d, count| d.child(count));

    let action_stack = v_flex()
        .flex_none()
        .items_end()
        .gap(sz(4.))
        .child(like_btn)
        .when(supports_comments, |d| {
            let state_cmt = state.clone();
            let in_comments = active_tab == NowTab::Comments;
            let cmt_label = comment_total.map(group_digits);
            d.child(
                div()
                    .id("np-comments")
                    .h(if compact_left { sz(20.) } else { sz(24.) })
                    .px(if compact_left { sz(6.) } else { sz(8.) })
                    .mr(if compact_left { sz(-6.) } else { sz(-8.) })
                    .gap(if compact_left { sz(4.) } else { sz(5.) })
                    .when(compact_left, |d| d.text_xs())
                    .when(!compact_left, |d| d.text_sm())
                    .font_medium()
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(in_comments, |d| d.bg(ink.opacity(0.14)).text_color(accent))
                    .when(!in_comments, |d| {
                        d.text_color(ink.opacity(0.76))
                            .hover(|s| s.bg(ink.opacity(0.10)).text_color(ink))
                    })
                    .tooltip(move |window, cx| {
                        Tooltip::new(
                            if in_comments {
                                t!("lyrics.tab")
                            } else {
                                t!("comments.tab")
                            }
                            .to_string(),
                        )
                        .build(window, cx)
                    })
                    .on_click(move |_, _, cx| {
                        state_cmt.update(cx, |s, cx| {
                            let next = if in_comments {
                                NowTab::Lyrics
                            } else {
                                NowTab::Comments
                            };
                            s.set_now_tab(next, cx)
                        })
                    })
                    .child(lucide("message-square").size(if compact_left {
                        sz(14.)
                    } else {
                        sz(16.)
                    }))
                    .when_some(cmt_label, |d, label| d.child(label)),
            )
        });

    // Track identity + like action with an invisible, borderless
    // feathered scrim so bright crystal corners never wash out text.
    let meta_block = v_flex()
        .relative()
        .w_full()
        .gap(if compact_left { sz(8.) } else { sz(10.) })
        // Seamless Gaussian-feathered ambient scrim (no box, no border, no hard edge).
        .child(
            div()
                .absolute()
                .left(sz(12.))
                .right(sz(12.))
                .top(sz(8.))
                .bottom(sz(8.))
                .rounded_full()
                .shadow(vec![BoxShadow {
                    color: black().opacity(0.30),
                    offset: point(px(0.), sz(2.)),
                    blur_radius: sz(48.),
                    spread_radius: sz(14.),
                    inset: false,
                }]),
        )
        .child(
            h_flex()
                .relative()
                .w_full()
                .items_start()
                .justify_between()
                .gap_3()
                .text_color(ink)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(sz(4.))
                        .child(
                            album_link(
                                state,
                                track,
                                "np-title",
                                track.name.clone(),
                                ink.opacity(0.92),
                            )
                            .when(compact_left, |d| d.text_xl().line_height(sz(28.)))
                            .when(!compact_left, |d| d.text_2xl().line_height(sz(34.)))
                            .font_bold(),
                        )
                        .child(
                            h_flex()
                                .min_w_0()
                                .overflow_hidden()
                                .gap_1()
                                .when(compact_left, |d| d.text_xs())
                                .when(!compact_left, |d| d.text_sm())
                                .text_color(ink.opacity(0.72))
                                .child(artist_links(state, track, ink.opacity(0.72), ink))
                                .when(!track.album.name.is_empty(), |d| {
                                    d.child(div().flex_none().child("·")).child(album_link(
                                        state,
                                        track,
                                        "np-album",
                                        track.album.name.clone(),
                                        ink,
                                    ))
                                }),
                        ),
                )
                .child(action_stack),
        )
        .when_some(active_chapter_title, |d, ch_title| {
            let state = state.clone();
            let in_chapters = active_tab == NowTab::Chapters;
            d.child(
                div()
                    .id("np-current-chapter")
                    .relative()
                    .max_w_full()
                    .self_start()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(ink.opacity(if in_chapters { 0.18 } else { 0.10 }))
                    .hover(|s| s.bg(ink.opacity(0.16)))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(if in_chapters {
                        accent
                    } else {
                        ink.opacity(0.85)
                    })
                    .truncate()
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| {
                            let next = if in_chapters {
                                NowTab::Lyrics
                            } else {
                                NowTab::Chapters
                            };
                            s.set_now_tab(next, cx)
                        })
                    })
                    .child(ch_title),
            )
        });

    v_flex()
        .w(left_col_w)
        .flex_none()
        .h_full()
        .pt(top_gap)
        .pb(bottom_gap)
        .items_center()
        .relative()
        .left(((vw - left_col_w) * 0.5 - horizontal_inset) * slide)
        .child(
            v_flex()
                .w(left_col_w)
                .gap(if compact_left { sz(20.) } else { sz(28.) })
                .child(artwork_slot)
                .child(meta_block),
        )
}
