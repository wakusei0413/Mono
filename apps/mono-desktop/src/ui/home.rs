use gpui_kit::component::button::Button;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{HomeSection, PlaylistSummary, format_count};
use rust_i18n::t;

use super::MonoApp;
use super::widgets::{cover, own_icon, sz};
use crate::assets::own;
use crate::state::{AppState, Load, Route};
use crate::theme::MonoTheme;

const CARD_MIN: f32 = 168.;
pub(super) const GAP: f32 = 24.;

/// Responsive card grid for the content area: `(columns, card size)` in
/// design units (before UI scale; `sz()` scales at draw time).
pub(super) fn grid_metrics(window: &Window) -> (usize, f32) {
    let avail = (window.viewport_size().width - super::sidebar::sidebar_width()).as_f32()
        / super::widgets::scale()
        - 64.;
    let cols = ((avail + GAP) / (CARD_MIN + GAP)).floor().clamp(2., 8.) as usize;
    let card = ((avail - GAP * (cols as f32 - 1.)) / cols as f32).floor();
    (cols, card)
}

impl MonoApp {
    pub(super) fn render_home(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.state.clone();
        let (home, primary) = {
            let s = self.state.read(cx);
            (s.home.clone(), s.primary())
        };

        let (cols, card) = grid_metrics(window);

        let body: AnyElement =
            match home {
                Load::Ready(sections) => v_flex()
                    .gap_8()
                    .children(sections.into_iter().map(|section| {
                        match section {
                            HomeSection::DailyHero { title, subtitle } => {
                                daily_hero(&state, title, subtitle, cx).into_any_element()
                            }
                            HomeSection::PlaylistGrid { title, items } => v_flex()
                                .gap_4()
                                .child(div().text_xl().font_bold().child(title))
                                .child(
                                    div().flex().flex_wrap().gap(sz(GAP)).children(
                                        items
                                            .into_iter()
                                            .map(|p| playlist_card(&state, primary, p, card, cx)),
                                    ),
                                )
                                .into_any_element(),
                        }
                    }))
                    .into_any_element(),
                Load::Failed(err) => page_error(&state, err, cx).into_any_element(),
                Load::Idle | Load::Loading => v_flex()
                    .gap_4()
                    .child(Skeleton::new().h(sz(150.)).w_full().rounded_lg())
                    .child(Skeleton::new().h(sz(24.)).w(sz(120.)))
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

fn daily_hero(
    state: &Entity<AppState>,
    title: String,
    subtitle: String,
    cx: &App,
) -> impl IntoElement {
    let accent = MonoTheme::get(cx).accent();
    let day = chrono_day();
    let state_open = state.clone();
    let state_play = state.clone();
    h_flex()
        .id("daily-hero")
        .h(sz(150.))
        .w_full()
        .px_10()
        .gap_6()
        .items_center()
        .rounded(sz(16.))
        .cursor_pointer()
        .bg(linear_gradient(
            90.,
            linear_color_stop(accent.opacity(0.85), 0.),
            linear_color_stop(
                Hsla {
                    h: (accent.h - 0.05).rem_euclid(1.0),
                    ..accent
                },
                1.,
            ),
        ))
        .text_color(white())
        .on_click(move |_, _, cx| {
            state_open.update(cx, |s, cx| {
                let p = s.primary();
                s.navigate(Route::Daily(p), cx)
            })
        })
        .child(
            div()
                .size(sz(84.))
                .rounded(sz(14.))
                .bg(white().opacity(0.18))
                .flex()
                .items_center()
                .justify_center()
                .text_3xl()
                .font_bold()
                .child(day),
        )
        .child(
            v_flex()
                .flex_1()
                .gap_1()
                .child(div().text_2xl().font_bold().child(title))
                .child(div().text_sm().opacity(0.85).child(subtitle)),
        )
        .child(
            div()
                .id("daily-play")
                .size(sz(52.))
                .rounded_full()
                .bg(white())
                .text_color(accent)
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.opacity(0.9))
                .child(own_icon(own::PLAY).size_6())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    state_play.update(cx, |s, cx| {
                        let p = s.primary();
                        s.navigate(Route::Daily(p), cx);
                        s.play_route_when_ready(Route::Daily(p), cx);
                    })
                }),
        )
}

fn chrono_day() -> String {
    // Local day of month without pulling in a date crate.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        + 8 * 3600; // NetEase refreshes at 06:00 Beijing time; show Beijing date.
    let days = secs.div_euclid(86_400);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    d.to_string()
}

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
