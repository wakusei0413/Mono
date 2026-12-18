//! 精选 (home): a cover-tinted "today" hero with a fanned deck of the daily
//! picks, a large card leading the first grid, and spring-driven hover
//! zoom and staggered entrance motion on every card.

use crate::theme::ThemeExt as _;
use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{HomeSection, PlaylistSummary, ProviderId, Track, format_count, format_duration};
use rust_i18n::t;

use super::MonoApp;
use super::dynamic::{DynamicExt as _, lazy_slot};
use super::motion::lerp;
use super::widgets::{cover, cover_frame, cover_image, lucide, own_icon, scale, sz};
use crate::assets::own;
use crate::state::{AppState, Load, Route};
use crate::theme::MonoTheme;

const CARD_MIN: f32 = 168.;
pub(super) const GAP: f32 = 24.;

const HERO_H: f32 = 232.;
const HERO_RADIUS: f32 = 20.;
/// Front cover of the hero deck. The backdrop reads this decoded size back
/// from the image cache, so keep both in sync.
const HERO_COVER: f32 = 136.;
const DECK_MAX: usize = 5;
/// Gap between stacked deck covers at rest and while the hero is hovered.
const STEP_REST: f32 = 34.;
const STEP_SPREAD: f32 = 60.;

/// Hover zoom: quick and nearly critically damped.
const HOVER_SPRING: SpringConfig = SpringConfig::new(340., 37., 1.);
/// Deck fan-out: a touch of overshoot so the covers settle playfully.
const DECK_SPRING: SpringConfig = SpringConfig::new(210., 29., 1.);

/// Responsive card grid for the content area: `(columns, card size)` in
/// design units (before UI scale; `sz()` scales at draw time).
pub(super) fn grid_metrics(window: &Window) -> (usize, f32) {
    let avail = content_width(window);
    let cols = ((avail + GAP) / (CARD_MIN + GAP)).floor().clamp(2., 8.) as usize;
    let card = ((avail - GAP * (cols as f32 - 1.)) / cols as f32).floor();
    (cols, card)
}

/// Width of the padded content column in design units.
fn content_width(window: &Window) -> f32 {
    (window.viewport_size().width - super::sidebar::sidebar_width()).as_f32() / scale() - 64.
}

/// Pointer tracking for the hover springs (`MonoApp::home_hover`).
fn hover_tracker(
    app: Entity<MonoApp>,
    key: SharedString,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    move |hovered: &bool, _, cx| {
        app.update(cx, |this, cx| {
            if *hovered {
                if this.home_hover.as_ref() != Some(&key) {
                    this.home_hover = Some(key.clone());
                    cx.notify();
                }
            } else if this.home_hover.as_ref() == Some(&key) {
                this.home_hover = None;
                cx.notify();
            }
        });
    }
}

fn hover_spring(hovered: bool) -> SpringAnimation<f32> {
    SpringAnimation::new(HOVER_SPRING)
        .to(if hovered { 1. } else { 0. })
        .with_epsilon(0.002)
}

impl MonoApp {
    pub(super) fn render_home(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app = cx.entity().clone();
        let state = self.state.clone();
        let (home, primary, daily) = {
            let s = self.state.read(cx);
            let primary = s.primary();
            (s.home.clone(), primary, s.page(&Route::Daily(primary)))
        };
        let daily: Option<Arc<Vec<Track>>> = match daily {
            Load::Ready(page) if !page.tracks.is_empty() => Some(page.tracks.clone()),
            _ => None,
        };

        let (cols, card) = grid_metrics(window);
        let compact = content_width(window) < 760.;
        let hover = self.home_hover.clone();
        let is_hovered = |key: &str| hover.as_deref() == Some(key);

        // Tint the hero with today's lead cover.
        let has_hero = matches!(&home, Load::Ready(sections)
            if sections.iter().any(|s| matches!(s, HomeSection::DailyHero { .. })));
        let mut hero_bg = None;
        if has_hero {
            let lead = daily
                .as_ref()
                .and_then(|t| t.first())
                .and_then(|t| t.album.cover_url.clone());
            let image_cache = self.image_cache.clone();
            self.home_backdrop.sync(
                lead.as_deref(),
                HERO_COVER,
                &image_cache,
                window,
                cx,
                |this| &mut this.home_backdrop,
            );
            // Neutral slate until the cover is decoded, then the controller
            // crossfades to the tint by itself.
            hero_bg = Some(self.home_backdrop.render_rounded(window, sz(HERO_RADIUS)));
        }

        let body: AnyElement =
            match home {
                Load::Ready(sections) => {
                    let mut children: Vec<AnyElement> = Vec::new();
                    if !has_hero {
                        children.push(greeting_header(cx));
                    }
                    let mut first_grid = true;
                    for section in sections {
                        match section {
                            HomeSection::DailyHero { title, subtitle } => {
                                children.push(daily_hero(
                                    &app,
                                    &state,
                                    title,
                                    subtitle,
                                    daily.clone(),
                                    hero_bg.take(),
                                    is_hovered("hero"),
                                    compact,
                                    cx,
                                ));
                            }
                            HomeSection::PlaylistGrid { title, items } => {
                                let sec_idx = children.len();
                                let bento = first_grid && cols >= 3 && items.len() > 2 * (cols - 2);
                                first_grid = false;
                                let total = items.len();
                                let est_rows = if bento {
                                    let after_bento = total.saturating_sub(1 + 2 * (cols - 2));
                                    2 + after_bento.div_ceil(cols)
                                } else {
                                    total.div_ceil(cols)
                                };
                                let est_h = sz(42. + est_rows as f32 * (card + 48. + GAP));
                                let slot_id = SharedString::from(format!(
                                    "home-sec-pl-{}-{sec_idx}",
                                    primary.key()
                                ));
                                let app = app.clone();
                                let state = state.clone();
                                let hover = hover.clone();
                                children.push(
                                    lazy_slot(slot_id, est_h, move |_, cx| {
                                        let is_hovered = |key: &str| hover.as_deref() == Some(key);
                                        let mut items = items.into_iter();
                                        let mut grid = v_flex().gap(sz(GAP));
                                        if bento {
                                            let lead = items.next().expect("bento needs items");
                                            let featured = home_card(
                                                &app,
                                                &state,
                                                primary,
                                                lead,
                                                card * 2. + GAP,
                                                true,
                                                &is_hovered,
                                                cx,
                                            );
                                            let mut rows = v_flex().gap(sz(GAP));
                                            for _ in 0..2 {
                                                let mut row = h_flex().gap(sz(GAP)).items_start();
                                                for p in items.by_ref().take(cols - 2) {
                                                    row = row.child(home_card(
                                                        &app,
                                                        &state,
                                                        primary,
                                                        p,
                                                        card,
                                                        false,
                                                        &is_hovered,
                                                        cx,
                                                    ));
                                                }
                                                rows = rows.child(row);
                                            }
                                            grid = grid.child(
                                                h_flex()
                                                    .gap(sz(GAP))
                                                    .items_start()
                                                    .child(featured)
                                                    .child(rows),
                                            );
                                        }
                                        let mut rest = div().flex().flex_wrap().gap(sz(GAP));
                                        for p in items {
                                            rest = rest.child(home_card(
                                                &app,
                                                &state,
                                                primary,
                                                p,
                                                card,
                                                false,
                                                &is_hovered,
                                                cx,
                                            ));
                                        }
                                        v_flex()
                                            .gap_4()
                                            .child(section_title(title, cx))
                                            .child(grid.child(rest))
                                            .into_any_element()
                                    })
                                    .initially_visible(sec_idx <= 2)
                                    .into_any_element(),
                                );
                            }
                            HomeSection::TrackGrid { title, items } => {
                                first_grid = false;
                                let tracks = Arc::new(items);
                                let sec_idx = children.len();
                                let est_rows = tracks.len().div_ceil(cols);
                                let est_h = sz(42. + est_rows as f32 * (card + 56. + GAP));
                                let slot_id = SharedString::from(format!(
                                    "home-sec-tr-{}-{sec_idx}",
                                    primary.key()
                                ));
                                let app = app.clone();
                                let state = state.clone();
                                let hover = hover.clone();
                                children.push(
                                    lazy_slot(slot_id, est_h, move |_, cx| {
                                        let is_hovered = |key: &str| hover.as_deref() == Some(key);
                                        let mut grid = div().flex().flex_wrap().gap(sz(GAP));
                                        for i in 0..tracks.len() {
                                            grid = grid.child(home_track_card(
                                                &app,
                                                &state,
                                                tracks.clone(),
                                                sec_idx,
                                                i,
                                                card,
                                                &is_hovered,
                                                cx,
                                            ));
                                        }
                                        v_flex()
                                            .gap_4()
                                            .child(section_title(title, cx))
                                            .child(grid)
                                            .into_any_element()
                                    })
                                    .initially_visible(sec_idx <= 2)
                                    .into_any_element(),
                                );
                            }
                        }
                    }
                    v_flex().gap_10().children(children).into_any_element()
                }
                Load::Failed(err) => page_error(&state, err, cx).into_any_element(),
                Load::Idle | Load::Loading => v_flex()
                    .gap_4()
                    .child(
                        Skeleton::new()
                            .h(sz(HERO_H))
                            .w_full()
                            .rounded(sz(HERO_RADIUS)),
                    )
                    .child(Skeleton::new().h(sz(24.)).w(sz(120.)).mt_6())
                    .child(div().flex().flex_wrap().gap(sz(GAP)).children(
                        (0..cols * 2).map(|_| Skeleton::new().size(sz(card)).rounded_lg()),
                    ))
                    .into_any_element(),
            };

        div()
            .id("home-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.home_scroll)
            .child(div().px_8().pt_4().pb_10().child(body))
            .into_any_element()
    }
}

fn section_title(title: String, cx: &App) -> impl IntoElement {
    let accent = MonoTheme::get(cx).accent();
    h_flex()
        .gap(sz(10.))
        .items_center()
        .child(div().w(sz(4.)).h(sz(18.)).rounded_full().bg(accent))
        .child(div().text_xl().font_bold().child(title))
}

/// Shown instead of the hero on platforms without a daily mix.
fn greeting_header(cx: &App) -> AnyElement {
    let now = LocalNow::get();
    v_flex()
        .gap_1()
        .child(div().text_size(sz(30.)).font_bold().child(now.greeting()))
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(now.date()),
        )
        .into_any_element()
}

// ------------------------------------------------------------------- hero

#[allow(clippy::too_many_arguments)]
fn daily_hero(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    title: String,
    subtitle: String,
    tracks: Option<Arc<Vec<Track>>>,
    tint: Option<AnyElement>,
    hovered: bool,
    compact: bool,
    cx: &App,
) -> AnyElement {
    let accent = MonoTheme::get(cx).accent();
    let now = LocalNow::get();
    let deck_len = tracks
        .as_ref()
        .map_or(0, |t| t.len().min(if compact { 3 } else { DECK_MAX }));
    let deck_w = HERO_COVER + deck_len.saturating_sub(1) as f32 * STEP_SPREAD;
    let radius = sz(HERO_RADIUS);

    let state_open = state.clone();
    let state_play = state.clone();
    let lead = tracks
        .as_ref()
        .and_then(|t| t.first())
        .map(|t| format!("{} — {}", t.name, t.artist_names()));
    let more = tracks.as_ref().map_or(0, |t| t.len().saturating_sub(1));

    let play_pill = h_flex()
        .id("daily-play")
        .h(sz(40.))
        .px(sz(20.))
        .gap_2()
        .items_center()
        .rounded_full()
        .bg(white())
        .text_color(hsla(0., 0., 0.1, 1.))
        .hover(|s| s.bg(white().opacity(0.88)))
        .child(div().text_color(accent).child(own_icon(own::PLAY).size_4()))
        .child(div().text_sm().font_semibold().child(t!("home.play_all")))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            state_play.update(cx, |s, cx| {
                let p = s.primary();
                s.play_route_when_ready(Route::Daily(p), cx);
            })
        });

    let text = v_flex()
        .flex_1()
        .min_w_0()
        .gap(sz(6.))
        .text_color(white())
        .child(
            h_flex()
                .gap_2()
                .text_sm()
                .font_medium()
                .opacity(0.82)
                .child(now.greeting())
                .child("·")
                .child(now.date()),
        )
        .child(
            div()
                .text_size(sz(34.))
                .line_height(sz(44.))
                .font_bold()
                .child(title),
        )
        .child(div().text_sm().opacity(0.78).truncate().child(subtitle))
        .when_some(lead, |d, lead| {
            d.child(
                h_flex()
                    .mt_1()
                    .gap(sz(6.))
                    .items_center()
                    .text_sm()
                    .min_w_0()
                    .child(lucide("music").small())
                    .child(div().font_medium().truncate().child(lead))
                    .when(more > 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .opacity(0.7)
                                .child(t!("home.daily_more", count = more)),
                        )
                    }),
            )
        })
        .child(h_flex().mt_3().child(play_pill));

    let right: AnyElement = match tracks {
        Some(tracks) if deck_len > 0 => cover_deck(state, tracks, deck_len, deck_w, hovered),
        _ => day_tile(&now),
    };

    let hero = div()
        .id("daily-hero")
        .relative()
        .h(sz(HERO_H))
        .w_full()
        .rounded(radius)
        .overflow_hidden()
        .cursor_pointer()
        // Matches the backdrop's neutral slate, so anti-aliased corners and
        // the moment before the cover tint arrives never flash another color.
        .bg(rgb(0x161a21))
        .on_hover(hover_tracker(app.clone(), "hero".into()))
        .on_click(move |_, _, cx| {
            state_open.update(cx, |s, cx| {
                let p = s.primary();
                s.navigate(Route::Daily(p), cx)
            })
        })
        .when_some(tint, |d, tint| d.child(tint))
        // Legibility scrim behind the text, plus a soft top sheen.
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(radius)
                .bg(linear_gradient(
                    90.,
                    linear_color_stop(black().opacity(0.34), 0.),
                    linear_color_stop(black().opacity(0.), 0.72),
                )),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(radius)
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(white().opacity(0.07), 0.),
                    linear_color_stop(white().opacity(0.), 0.55),
                )),
        )
        // Editorial day numeral watermark.
        .when(deck_len > 0 && !compact, |d| {
            d.child(
                div()
                    .absolute()
                    .bottom(sz(-58.))
                    .right(sz(deck_w + 72.))
                    .text_size(sz(196.))
                    .line_height(sz(196.))
                    .font_weight(FontWeight::BLACK)
                    .text_color(white().opacity(0.08))
                    .child(format!("{:02}", now.day)),
            )
        })
        .child(
            h_flex()
                .absolute()
                .inset_0()
                .pl(sz(40.))
                .pr(sz(36.))
                .gap_8()
                .items_center()
                .child(text)
                .child(right),
        )
        // Hairline edge so the card reads as glass on any background.
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(radius)
                .border_1()
                .border_color(white().opacity(0.1)),
        );

    hero.into_any_element()
}

/// Today's first picks as a stacked deck that fans out while hovered.
fn cover_deck(
    state: &Entity<AppState>,
    tracks: Arc<Vec<Track>>,
    len: usize,
    width: f32,
    hovered: bool,
) -> AnyElement {
    let state = state.clone();
    div()
        .relative()
        .flex_none()
        .w(sz(width))
        .h(sz(HERO_COVER))
        .with_spring(
            "hero-deck",
            SpringAnimation::new(DECK_SPRING)
                .to(if hovered { 1. } else { 0. })
                .with_epsilon(0.002),
            move |el, d| {
                // Back to front so the lead cover paints on top.
                el.children((0..len).rev().map(|i| {
                    let fi = i as f32;
                    let size = HERO_COVER * (1. - fi * lerp(0.085, 0.045, d));
                    let right = fi * lerp(STEP_REST, STEP_SPREAD, d);
                    let top = (HERO_COVER - size) / 2.;
                    let alpha = 1. - fi * lerp(0.17, 0.05, d);
                    let radius = sz(10. * size / HERO_COVER + 2.);
                    let url = tracks[i].album.cover_url.clone();
                    let state = state.clone();
                    let tracks = tracks.clone();
                    let art = cover_frame(
                        radius,
                        white().opacity(0.14),
                        url.as_deref()
                            .map(|url| cover_image(url, HERO_COVER, radius)),
                    );
                    art.id(("deck-cover", i))
                        .absolute()
                        .right(sz(right))
                        .top(sz(top))
                        .opacity(alpha)
                        .size(sz(size))
                        .shadow(vec![BoxShadow {
                            color: black().opacity(0.2),
                            offset: point(px(0.), sz(4.)),
                            blur_radius: sz(12.),
                            spread_radius: sz(-4.),
                            inset: false,
                        }])
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            state.update(cx, |s, cx| s.play_list(&tracks, i, cx));
                        })
                }))
            },
        )
        .into_any_element()
}

/// Placeholder for the deck until today's picks have loaded.
fn day_tile(now: &LocalNow) -> AnyElement {
    v_flex()
        .flex_none()
        .size(sz(HERO_COVER))
        .rounded(sz(18.))
        .bg(white().opacity(0.14))
        .border_1()
        .border_color(white().opacity(0.22))
        .items_center()
        .justify_center()
        .text_color(white())
        .child(
            div()
                .text_size(sz(56.))
                .line_height(sz(60.))
                .font_bold()
                .child(now.day.to_string()),
        )
        .child(div().text_xs().opacity(0.8).child(now.weekday()))
        .into_any_element()
}

// ------------------------------------------------------------------ cards

/// A playlist card whose cover grows slightly in place while hovered.
/// `big` is the larger card that leads the first grid at twice the size.
#[allow(clippy::too_many_arguments)]
fn home_card(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    provider: ProviderId,
    p: PlaylistSummary,
    size: f32,
    big: bool,
    is_hovered: &dyn Fn(&str) -> bool,
    cx: &App,
) -> AnyElement {
    let key: SharedString = format!("card-{}", p.id).into();
    let hovered = is_hovered(&key);
    let accent = MonoTheme::get(cx).accent();
    let muted = cx.theme().muted;
    let primary = cx.theme().primary;
    let radius = sz(MonoTheme::get(cx).cover_radius * (size / 200.0).clamp(0.35, 1.0));
    let on_hover = hover_tracker(app.clone(), key.clone());
    let open = open_playlist(state, provider, p.id.clone());
    let play = play_playlist(state, provider, p.id.clone());
    let count = (p.play_count > 0).then(|| format_count(p.play_count));
    let PlaylistSummary {
        id,
        name,
        cover_url,
        ..
    } = p;
    // Hover growth on each side, as a fraction of the cover.
    let zoom = if big { 0.015 } else { 0.03 };
    let fab = if big { 52. } else { 40. };

    let card = v_flex()
        .id(key.clone())
        .w(sz(size))
        .gap(sz(if big { 12. } else { 8. }))
        .cursor_pointer()
        .on_hover(on_hover)
        .on_click(open)
        .child(div().relative().size(sz(size)).flex_none().with_spring(
            SharedString::from(format!("{key}-zoom")),
            hover_spring(hovered),
            move |el, h| {
                let inset = super::widgets::zoom_inset(size * zoom, h);
                // Fixed request size: zooming must not refetch.
                let art = cover_frame(
                    radius,
                    muted,
                    cover_url
                        .as_deref()
                        .map(|url| cover_image(url, size, radius)),
                );
                el.child(
                    art.absolute()
                        .left(inset)
                        .top(inset)
                        .right(inset)
                        .bottom(inset)
                        .when_some(count, |d, count| {
                            d.child(
                                h_flex()
                                    .absolute()
                                    .top_2()
                                    .right_2()
                                    .px_2()
                                    .py(sz(2.))
                                    .gap_1()
                                    .rounded_full()
                                    .bg(black().opacity(0.35))
                                    .text_color(white())
                                    .text_xs()
                                    .items_center()
                                    .child(Icon::new(IconName::Play).xsmall())
                                    .child(count),
                            )
                        })
                        .child(
                            div()
                                .absolute()
                                .right(sz(fab / 4.))
                                .bottom(sz(fab / 4.))
                                .child(play_fab(
                                    SharedString::from(format!("play-{id}")),
                                    fab,
                                    accent,
                                    h,
                                    play,
                                )),
                        ),
                )
            },
        ))
        .child(
            div()
                .line_clamp(2)
                .when(big, |d| d.text_lg().font_semibold())
                .when(!big, |d| d.text_sm())
                .when(hovered, |d| d.text_color(primary))
                .child(name),
        );
    card.dynamic_motion(SharedString::from(format!(
        "dyn-home-{}-{key}",
        provider.key()
    )))
    .into_any_element()
}

/// A directly playable track card (used by Bilibili's recommendation & picks grids).
#[allow(clippy::too_many_arguments)]
fn home_track_card(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    tracks: Arc<Vec<Track>>,
    section_idx: usize,
    index: usize,
    size: f32,
    is_hovered: &dyn Fn(&str) -> bool,
    cx: &App,
) -> AnyElement {
    let track = &tracks[index];
    let key: SharedString = format!("tcard-{section_idx}-{}-{}", index, track.key.id).into();
    let hovered = is_hovered(&key);
    let accent = MonoTheme::get(cx).accent();
    let muted = cx.theme().muted;
    let muted_fg = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let radius = sz(MonoTheme::get(cx).cover_radius * (size / 200.0).clamp(0.35, 1.0));
    let on_hover = hover_tracker(app.clone(), key.clone());
    let cover_url = track.album.cover_url.clone();
    let name = track.name.clone();
    let artist = track.artist_names();
    let dur = (track.duration_ms > 0).then(|| format_duration(track.duration_ms));
    let zoom = 0.03;
    let fab = 40.;

    let state_card = state.clone();
    let tracks_card = tracks.clone();
    let state_fab = state.clone();
    let tracks_fab = tracks.clone();
    let fab_id = SharedString::from(format!("play-{key}"));

    v_flex()
        .id(key.clone())
        .w(sz(size))
        .gap(sz(8.))
        .cursor_pointer()
        .on_hover(on_hover)
        .on_click(move |_, _, cx| {
            state_card.update(cx, |s, cx| s.play_list(&tracks_card, index, cx))
        })
        .child(div().relative().size(sz(size)).flex_none().with_spring(
            SharedString::from(format!("{key}-zoom")),
            hover_spring(hovered),
            move |el, h| {
                let inset = super::widgets::zoom_inset(size * zoom, h);
                let art = cover_frame(
                    radius,
                    muted,
                    cover_url
                        .as_deref()
                        .map(|url| cover_image(url, size, radius)),
                );
                el.child(
                    art.absolute()
                        .left(inset)
                        .top(inset)
                        .right(inset)
                        .bottom(inset)
                        .when_some(dur, |d, dur| {
                            d.child(
                                div()
                                    .absolute()
                                    .top_2()
                                    .right_2()
                                    .px_2()
                                    .py(sz(2.))
                                    .rounded_full()
                                    .bg(black().opacity(0.45))
                                    .text_color(white())
                                    .text_xs()
                                    .child(dur),
                            )
                        })
                        .child(
                            div()
                                .absolute()
                                .right(sz(fab / 4.))
                                .bottom(sz(fab / 4.))
                                .child(play_fab(fab_id, fab, accent, h, move |_, _, cx| {
                                    state_fab
                                        .update(cx, |s, cx| s.play_list(&tracks_fab, index, cx))
                                })),
                        ),
                )
            },
        ))
        .child(
            v_flex()
                .gap(sz(2.))
                .child(
                    div()
                        .line_clamp(2)
                        .text_sm()
                        .when(hovered, |d| d.text_color(primary))
                        .child(name),
                )
                .when(!artist.is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(muted_fg)
                            .truncate()
                            .child(artist),
                    )
                }),
        )
        .dynamic_motion(SharedString::from(format!("dyn-home-{key}")))
        .into_any_element()
}

/// Round accent play button that fades in with the card's hover.
fn play_fab(
    id: impl Into<ElementId>,
    size: f32,
    accent: Hsla,
    alpha: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .size(sz(size))
        .flex_none()
        .rounded_full()
        .bg(accent)
        .text_color(white())
        .opacity(alpha.clamp(0., 1.))
        .flex()
        .items_center()
        .justify_center()
        .hover(|s| s.bg(accent.opacity(0.88)))
        .child(own_icon(own::PLAY).size(sz(size * 0.42)))
        .on_click(move |e, w, cx| {
            cx.stop_propagation();
            on_click(e, w, cx)
        })
}

fn open_playlist(
    state: &Entity<AppState>,
    provider: ProviderId,
    id: String,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let state = state.clone();
    move |_, _, cx| {
        let id = id.clone();
        state.update(cx, |s, cx| s.navigate(Route::Playlist(provider, id), cx))
    }
}

fn play_playlist(
    state: &Entity<AppState>,
    provider: ProviderId,
    id: String,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let state = state.clone();
    move |_, _, cx| {
        let id = id.clone();
        state.update(cx, |s, cx| {
            s.play_route_when_ready(Route::Playlist(provider, id), cx)
        })
    }
}

// ------------------------------------------------------------------- time

/// Local wall-clock date and hour for the greeting.
struct LocalNow {
    month: u32,
    day: u32,
    /// 0 = Sunday.
    weekday: u32,
    hour: u32,
}

impl LocalNow {
    #[cfg(target_os = "windows")]
    fn get() -> Self {
        // SAFETY: GetLocalTime only writes the returned struct.
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        Self {
            month: t.wMonth as u32,
            day: t.wDay as u32,
            weekday: t.wDayOfWeek as u32,
            hour: t.wHour as u32,
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn get() -> Self {
        // No timezone database here; assume Beijing time like the providers.
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
            + 8 * 3600;
        let days = secs.div_euclid(86_400);
        // Civil-from-days (Howard Hinnant).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        Self {
            month,
            day,
            weekday: (days + 4).rem_euclid(7) as u32,
            hour: (secs.rem_euclid(86_400) / 3600) as u32,
        }
    }

    fn greeting(&self) -> String {
        match self.hour {
            5..=10 => t!("home.greeting_morning"),
            11..=12 => t!("home.greeting_noon"),
            13..=17 => t!("home.greeting_afternoon"),
            18..=22 => t!("home.greeting_evening"),
            _ => t!("home.greeting_night"),
        }
        .into_owned()
    }

    fn weekday(&self) -> String {
        match self.weekday {
            0 => t!("home.weekday.w0"),
            1 => t!("home.weekday.w1"),
            2 => t!("home.weekday.w2"),
            3 => t!("home.weekday.w3"),
            4 => t!("home.weekday.w4"),
            5 => t!("home.weekday.w5"),
            _ => t!("home.weekday.w6"),
        }
        .into_owned()
    }

    fn date(&self) -> String {
        let month = match self.month {
            1 => t!("home.month.m1"),
            2 => t!("home.month.m2"),
            3 => t!("home.month.m3"),
            4 => t!("home.month.m4"),
            5 => t!("home.month.m5"),
            6 => t!("home.month.m6"),
            7 => t!("home.month.m7"),
            8 => t!("home.month.m8"),
            9 => t!("home.month.m9"),
            10 => t!("home.month.m10"),
            11 => t!("home.month.m11"),
            _ => t!("home.month.m12"),
        };
        t!(
            "home.date",
            month = month,
            day = self.day,
            weekday = self.weekday()
        )
        .into_owned()
    }
}

// ----------------------------------------------------------------- shared

pub(super) fn playlist_card(
    state: &Entity<AppState>,
    provider: mono_core::ProviderId,
    p: PlaylistSummary,
    size: f32,
    cx: &App,
) -> impl IntoElement {
    let state = state.clone();
    let id = p.id.clone();
    let show_count = p.play_count > 0;
    v_flex()
        .id(SharedString::from(format!("card-{}", p.id)))
        .w(sz(size))
        .gap_2()
        .cursor_pointer()
        .group("card")
        .on_click(move |_, _, cx| {
            let id = id.clone();
            state.update(cx, |s, cx| s.navigate(Route::Playlist(provider, id), cx))
        })
        .child(
            div()
                .relative()
                .child(cover(p.cover_url.as_deref(), size, cx))
                .when(show_count, |d| {
                    d.child(
                        h_flex()
                            .absolute()
                            .top_2()
                            .right_2()
                            .px_2()
                            .py(sz(2.))
                            .gap_1()
                            .rounded_full()
                            .bg(black().opacity(0.35))
                            .text_color(white())
                            .text_xs()
                            .items_center()
                            .child(Icon::new(IconName::Play).xsmall())
                            .child(format_count(p.play_count)),
                    )
                }),
        )
        .child(
            div()
                .text_sm()
                .line_clamp(2)
                .group_hover("card", |s| s.text_color(cx.theme().primary))
                .child(p.name),
        )
        .dynamic_grid_item(SharedString::from(format!(
            "dyn-pl-{}-{}",
            provider.key(),
            p.id
        )))
}

pub(super) fn page_error(state: &Entity<AppState>, err: String, cx: &App) -> impl IntoElement {
    let state = state.clone();
    v_flex()
        .py_20()
        .gap_3()
        .items_center()
        .text_color(cx.theme().muted_foreground)
        .child(Icon::new(IconName::CircleAlert).large())
        .child(div().text_sm().child(err))
        .child(
            Button::new("retry")
                .label(t!("home.retry"))
                .outline()
                .small()
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.refresh(cx))),
        )
}
