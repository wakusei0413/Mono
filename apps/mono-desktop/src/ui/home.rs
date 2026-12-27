//! 精选 (home): one endless wall of cards mixing every platform's playlists
//! and songs, under a cover-tinted "today" hero with a fanned deck of each
//! platform's daily picks. Cards zoom on a spring and rise in as they appear.

use crate::theme::ThemeExt as _;
use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{PlaylistSummary, ProviderId, Track, format_count, format_duration};
use rust_i18n::t;

use super::MonoApp;
use super::dynamic::{DynamicExt as _, lazy_slot};
use super::motion::lerp;
use super::widgets::{
    cover, cover_frame, cover_image, lucide, own_icon, provider_icon, scale, source_label, sz,
};
use crate::assets::own;
use crate::state::{AppState, HomeFeed, HomeItem, Load, Route};
use crate::theme::MonoTheme;

const CARD_MIN: f32 = 168.;
pub(super) const GAP: f32 = 24.;

const HERO_H: f32 = 232.;
const HERO_RADIUS: f32 = 20.;
/// Front cover of the hero deck. The backdrop reads this decoded size back
/// from the image cache, so keep both in sync.
const HERO_COVER: f32 = 136.;
const DECK_MAX: usize = 5;
/// The smaller heroes used when several platforms have daily picks.
const SHARED_HERO_H: f32 = 196.;
const SHARED_HERO_COVER: f32 = 112.;
const SHARED_DECK_MAX: usize = 3;
const SHARED_HERO_MIN_W: f32 = 420.;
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
        let (feed, dailies) = {
            let s = self.state.read(cx);
            let feed = s.home_feed();
            let dailies: Vec<Option<Arc<Vec<Track>>>> = feed
                .heroes
                .iter()
                .map(|(id, ..)| match s.page(&Route::Daily(*id)) {
                    Load::Ready(page) if !page.tracks.is_empty() => Some(page.tracks.clone()),
                    _ => None,
                })
                .collect();
            (feed, dailies)
        };
        let HomeFeed {
            platforms,
            heroes,
            items,
            loading,
            loading_more,
            can_load_more,
            failed,
        } = feed;

        let (cols, card) = grid_metrics(window);
        let compact = content_width(window) < 760.;
        let hover = self.home_hover.clone();
        let is_hovered = |key: &str| hover.as_deref() == Some(key);
        // Cards and heroes name their platform once there are several.
        let several = platforms.len() > 1;
        let shared = heroes.len() > 1;

        let mut children: Vec<AnyElement> = Vec::new();
        if heroes.len() != 1 && (!heroes.is_empty() || !items.is_empty()) {
            children.push(greeting_header(cx));
        }
        let mut hero_cards = Vec::new();
        for ((provider, title, subtitle), daily) in heroes.into_iter().zip(dailies) {
            // Tint the hero with today's lead cover.
            let lead = daily
                .as_ref()
                .and_then(|t| t.first())
                .and_then(|t| t.album.cover_url.clone());
            let image_cache = self.image_cache.clone();
            let backdrop = self.home_backdrops.entry(provider).or_default();
            backdrop.sync(
                lead.as_deref(),
                if shared {
                    SHARED_HERO_COVER
                } else {
                    HERO_COVER
                },
                &image_cache,
                window,
                cx,
                move |this: &mut Self| this.home_backdrops.entry(provider).or_default(),
            );
            // Neutral slate until the cover is decoded, then the controller
            // crossfades to the tint by itself.
            let tint = backdrop.render_rounded(window, sz(HERO_RADIUS));
            let hovered = is_hovered(&format!("hero-{}", provider.key()));
            hero_cards.push(daily_hero(
                &app,
                &state,
                HeroContent {
                    provider,
                    title,
                    subtitle,
                    tracks: daily,
                    tint,
                    badge: several,
                    shared,
                },
                hovered,
                compact,
                cx,
            ));
        }
        if shared {
            children.push(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(sz(GAP))
                    .children(
                        hero_cards
                            .into_iter()
                            .map(|hero| div().flex_1().min_w(sz(SHARED_HERO_MIN_W)).child(hero)),
                    )
                    .into_any_element(),
            );
        } else {
            children.extend(hero_cards);
        }

        if !items.is_empty() {
            // Songs play on through the other songs of the wall.
            let tracks: Arc<Vec<Track>> = Arc::new(
                items
                    .iter()
                    .filter_map(|item| match item {
                        HomeItem::Track(t) => Some(t.clone()),
                        HomeItem::Playlist(..) => None,
                    })
                    .collect(),
            );
            let est_h = sz(card + 56.);
            let mut grid = v_flex().gap(sz(GAP));
            let mut items = items.into_iter();
            let mut track_at = 0;
            for row in 0usize.. {
                let cards: Vec<(HomeItem, usize)> = items
                    .by_ref()
                    .take(cols)
                    .map(|item| {
                        let at = track_at;
                        track_at += usize::from(matches!(item, HomeItem::Track(_)));
                        (item, at)
                    })
                    .collect();
                if cards.is_empty() {
                    break;
                }
                let app = app.clone();
                let state = state.clone();
                let tracks = tracks.clone();
                let hover = hover.clone();
                grid = grid.child(
                    lazy_slot(("home-row", row), est_h, move |_, cx| {
                        let is_hovered = |key: &str| hover.as_deref() == Some(key);
                        let mut line = h_flex().gap(sz(GAP)).items_start();
                        for (item, at) in cards {
                            let badge = several.then(|| item.provider());
                            line = line.child(match item {
                                HomeItem::Playlist(provider, p) => home_card(
                                    &app,
                                    &state,
                                    provider,
                                    p,
                                    card,
                                    badge,
                                    &is_hovered,
                                    cx,
                                ),
                                HomeItem::Track(_) => home_track_card(
                                    &app,
                                    &state,
                                    tracks.clone(),
                                    at,
                                    card,
                                    badge,
                                    &is_hovered,
                                    cx,
                                ),
                            });
                        }
                        line.into_any_element()
                    })
                    .initially_visible(row <= 3),
                );
            }
            children.push(grid.into_any_element());
        }

        let skeletons = || {
            div()
                .flex()
                .flex_wrap()
                .gap(sz(GAP))
                .children((0..cols * 2).map(|_| Skeleton::new().size(sz(card)).rounded_lg()))
        };
        if loading {
            if children.is_empty() {
                children.push(
                    Skeleton::new()
                        .h(sz(HERO_H))
                        .w_full()
                        .rounded(sz(HERO_RADIUS))
                        .into_any_element(),
                );
            }
            children.push(skeletons().into_any_element());
        } else if can_load_more || loading_more {
            // Comes into view well before the end and asks for the next batch.
            let state = state.clone();
            let more = skeletons();
            children.push(
                lazy_slot("home-more", sz(card * 2. + GAP), move |window, cx| {
                    if !loading_more {
                        window.defer(cx, move |_, cx| {
                            state.update(cx, |s, cx| s.load_more_home(cx))
                        });
                    }
                    more.into_any_element()
                })
                .overscan(sz(card * 4.))
                .into_any_element(),
            );
        }
        // One error for the whole page if that is all there is, else a line
        // under what did load.
        if children.is_empty() {
            if let Some((_, err)) = failed.first() {
                children.push(page_error(&state, err.clone(), cx).into_any_element());
            } else {
                children.push(self.no_sources(cx));
            }
        } else {
            for (provider, err) in failed {
                children.push(platform_error(&state, provider, err, cx));
            }
        }
        let body = v_flex().gap_10().children(children);

        div()
            .id("home-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.home_scroll)
            .child(div().px_8().pt_4().pb_10().child(body))
            .into_any_element()
    }

    /// The page when no source with a home page is on.
    fn no_sources(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .w_full()
            .items_center()
            .gap_4()
            .py_20()
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("home.no_sources")),
            )
            .child(
                Button::new("home-plugins")
                    .icon(lucide("puzzle"))
                    .label(t!("home.manage_plugins"))
                    .on_click(cx.listener(|this, _, _, cx| this.open_plugins(cx))),
            )
            .into_any_element()
    }
}

/// A platform whose part of the page failed to load.
fn platform_error(
    state: &Entity<AppState>,
    provider: ProviderId,
    err: String,
    cx: &App,
) -> AnyElement {
    let state = state.clone();
    h_flex()
        .gap_2()
        .items_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(provider_icon(provider).size(sz(16.)))
        .child(source_label(provider))
        .child(div().flex_1().min_w_0().truncate().child(err))
        .child(
            Button::new(SharedString::from(format!("retry-home-{}", provider.key())))
                .label(t!("home.retry"))
                .outline()
                .small()
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.refresh(cx))),
        )
        .into_any_element()
}

/// Heads the page unless a single hero carries the greeting itself.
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

struct HeroContent {
    provider: ProviderId,
    title: String,
    subtitle: String,
    tracks: Option<Arc<Vec<Track>>>,
    tint: AnyElement,
    /// Name the platform: the page shows several.
    badge: bool,
    /// One of several heroes, side by side and smaller.
    shared: bool,
}

fn daily_hero(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    content: HeroContent,
    hovered: bool,
    compact: bool,
    cx: &App,
) -> AnyElement {
    let HeroContent {
        provider,
        title,
        subtitle,
        tracks,
        tint,
        badge,
        shared,
    } = content;
    let accent = MonoTheme::get(cx).accent();
    let now = LocalNow::get();
    let (height, cover_size, max) = if shared {
        (SHARED_HERO_H, SHARED_HERO_COVER, SHARED_DECK_MAX)
    } else if compact {
        (HERO_H, HERO_COVER, 3)
    } else {
        (HERO_H, HERO_COVER, DECK_MAX)
    };
    let deck_len = tracks.as_ref().map_or(0, |t| t.len().min(max));
    let deck_w =
        cover_size + deck_len.saturating_sub(1) as f32 * STEP_SPREAD * cover_size / HERO_COVER;
    let radius = sz(HERO_RADIUS);
    let hover_key: SharedString = format!("hero-{}", provider.key()).into();

    let state_open = state.clone();
    let state_play = state.clone();
    let lead = tracks
        .as_ref()
        .and_then(|t| t.first())
        .map(|t| format!("{} — {}", t.name, t.artist_names()));
    let more = tracks.as_ref().map_or(0, |t| t.len().saturating_sub(1));

    let play_pill = h_flex()
        .id(SharedString::from(format!("daily-play-{}", provider.key())))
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
                s.play_route_when_ready(Route::Daily(provider), cx);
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
                .items_center()
                .text_sm()
                .font_medium()
                .opacity(0.82)
                .when(!shared, |d| {
                    d.child(now.greeting()).child("·").child(now.date())
                })
                .when(badge, |d| {
                    d.when(!shared, |d| d.child("·")).child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(provider_icon(provider).size(sz(14.)))
                            .child(source_label(provider)),
                    )
                }),
        )
        .child(
            div()
                .text_size(sz(if shared { 26. } else { 34. }))
                .line_height(sz(if shared { 34. } else { 44. }))
                .font_bold()
                .truncate()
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
        .child(
            h_flex()
                .mt(sz(if shared { 4. } else { 12. }))
                .child(play_pill),
        );

    let right: AnyElement = match tracks {
        Some(tracks) if deck_len > 0 => {
            cover_deck(state, tracks, deck_len, cover_size, deck_w, hovered)
        }
        _ => day_tile(&now, cover_size),
    };

    let hero = div()
        .id(SharedString::from(format!("daily-hero-{}", provider.key())))
        .relative()
        .h(sz(height))
        .w_full()
        .rounded(radius)
        .overflow_hidden()
        .cursor_pointer()
        // Matches the backdrop's neutral slate, so anti-aliased corners and
        // the moment before the cover tint arrives never flash another color.
        .bg(rgb(0x161a21))
        .on_hover(hover_tracker(app.clone(), hover_key))
        .on_click(move |_, _, cx| {
            state_open.update(cx, |s, cx| s.navigate(Route::Daily(provider), cx))
        })
        .child(tint)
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
        .when(deck_len > 0 && !compact && !shared, |d| {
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
                .pl(sz(if shared { 28. } else { 40. }))
                .pr(sz(if shared { 24. } else { 36. }))
                .gap(sz(if shared { 16. } else { 32. }))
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
    cover_size: f32,
    width: f32,
    hovered: bool,
) -> AnyElement {
    let state = state.clone();
    div()
        .relative()
        .flex_none()
        .w(sz(width))
        .h(sz(cover_size))
        .with_spring(
            "hero-deck",
            SpringAnimation::new(DECK_SPRING)
                .to(if hovered { 1. } else { 0. })
                .with_epsilon(0.002),
            move |el, d| {
                // Back to front so the lead cover paints on top.
                el.children((0..len).rev().map(|i| {
                    let fi = i as f32;
                    let size = cover_size * (1. - fi * lerp(0.085, 0.045, d));
                    let right = fi * lerp(STEP_REST, STEP_SPREAD, d) * cover_size / HERO_COVER;
                    let top = (cover_size - size) / 2.;
                    let alpha = 1. - fi * lerp(0.17, 0.05, d);
                    let radius = sz(10. * size / cover_size + 2.);
                    let url = tracks[i].album.cover_url.clone();
                    let state = state.clone();
                    let tracks = tracks.clone();
                    let art = cover_frame(
                        radius,
                        white().opacity(0.14),
                        url.as_deref()
                            .map(|url| cover_image(url, cover_size, radius)),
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
fn day_tile(now: &LocalNow, size: f32) -> AnyElement {
    v_flex()
        .flex_none()
        .size(sz(size))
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
#[allow(clippy::too_many_arguments)]
fn home_card(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    provider: ProviderId,
    p: PlaylistSummary,
    size: f32,
    badge: Option<ProviderId>,
    is_hovered: &dyn Fn(&str) -> bool,
    cx: &App,
) -> AnyElement {
    let key: SharedString = format!("card-{}-{}", provider.key(), p.id).into();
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
    let zoom = 0.03;
    let fab = 40.;

    let card = v_flex()
        .id(key.clone())
        .w(sz(size))
        .gap(sz(8.))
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
                        .when_some(badge, |d, id| d.child(platform_mark(id)))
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
                                    SharedString::from(format!("play-{}-{id}", provider.key())),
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
                .text_sm()
                .when(hovered, |d| d.text_color(primary))
                .child(name),
        );
    card.dynamic_motion(SharedString::from(format!(
        "dyn-home-{}-{key}",
        provider.key()
    )))
    .into_any_element()
}

/// A directly playable track card.
#[allow(clippy::too_many_arguments)]
fn home_track_card(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    tracks: Arc<Vec<Track>>,
    index: usize,
    size: f32,
    badge: Option<ProviderId>,
    is_hovered: &dyn Fn(&str) -> bool,
    cx: &App,
) -> AnyElement {
    let track = &tracks[index];
    let key: SharedString = format!("tcard-{}-{}", track.key.provider.key(), track.key.id).into();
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
                        .when_some(badge, |d, id| d.child(platform_mark(id)))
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

/// The platform a card of the mixed wall is from.
fn platform_mark(id: ProviderId) -> impl IntoElement {
    div()
        .absolute()
        .top_2()
        .left_2()
        .size(sz(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(white().opacity(0.9))
        .child(provider_icon(id).size(sz(15.)).text_color(rgb(id.color())))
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
