//! 排行榜 (Charts): full-width multi-platform song popularity & heat rankings,
//! reached from the left sidebar under 发现 -> 排行榜.

use crate::theme::ThemeExt as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Chart, ChartEntry, ChartSummary, ProviderId, RankTrend, format_count};
use rust_i18n::t;

use super::MonoApp;
use super::tracks::{SONG_ALBUM_WIDTH, SongRowLayout, song_row};
use super::widgets::{cover, lucide, own_icon, provider_icon, scale, sz};
use crate::assets::own;
use crate::state::{AppState, Load};
use crate::theme::MonoTheme;

pub struct ChartsListState {
    list: ListState,
    /// `(provider, chart_id, track_count)` currently synced into `list`.
    key: Option<(ProviderId, Option<String>, usize)>,
}

impl Default for ChartsListState {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, sz(600.)),
            key: None,
        }
    }
}

impl ChartsListState {
    fn sync(&mut self, pid: ProviderId, chart_id: Option<String>, tracks_len: usize) {
        let items = tracks_len + 1; // + header
        match &self.key {
            Some((p, cid, old)) if *p == pid && *cid == chart_id => {
                if *old != tracks_len {
                    self.list.splice(1..*old + 1, tracks_len);
                }
            }
            _ => self.list.reset(items),
        }
        self.key = Some((pid, chart_id, tracks_len));
    }
}

impl MonoApp {
    pub(super) fn render_charts_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.state.clone();
        let app = cx.entity().clone();

        let (platforms, active_pid, list_load, active_chart_id, detail_load) = {
            let s = self.state.read(cx);
            let platforms = s.chart_platforms();
            let active_pid = if platforms.contains(&s.chart_provider) {
                s.chart_provider
            } else {
                platforms.first().copied().unwrap_or(ProviderId::NetEase)
            };
            let list_load = s.chart_list(active_pid);
            let active_chart_id = s.selected_chart_id(active_pid);
            let detail_load = active_chart_id
                .as_deref()
                .map(|id| s.chart_detail(active_pid, id))
                .unwrap_or(Load::Idle);
            (
                platforms,
                active_pid,
                list_load,
                active_chart_id,
                detail_load,
            )
        };

        if matches!(list_load, Load::Idle) {
            let s = self.state.clone();
            cx.defer(move |cx| {
                s.update(cx, |s, cx| s.load_charts(active_pid, false, cx));
            });
        }

        let ready_chart: Option<Arc<Chart>> = detail_load.ready().cloned();
        let entries_len = ready_chart.as_ref().map_or(0, |c| c.entries.len());
        let has_trends = ready_chart
            .as_ref()
            .is_some_and(|c| c.entries.iter().any(|e| e.trend.is_some()));

        // Body has 1 header row + either the ranked tracks or 1 status row (loading/error/empty).
        let body_rows = if entries_len > 0 { entries_len } else { 1 };
        self.charts_list
            .sync(active_pid, active_chart_id.clone(), body_rows);

        let width = (window.viewport_size().width - super::sidebar::sidebar_width()).as_f32()
            / scale()
            - 64.;
        let slots = ((width / 150.) as usize).clamp(1, 6);
        let platforms = Arc::new(platforms);
        let list_load = Arc::new(list_load);
        let detail_load = Arc::new(detail_load);
        let active_chart_id = Arc::new(active_chart_id);

        list(self.charts_list.list.clone(), move |ix, _, cx| {
            if ix == 0 {
                return page_header(
                    &state,
                    &platforms,
                    slots,
                    active_pid,
                    &list_load,
                    active_chart_id.as_deref(),
                    &detail_load,
                    has_trends,
                    cx,
                );
            }
            if let Some(entry) = ready_chart
                .as_ref()
                .and_then(|chart| chart.entries.get(ix - 1))
                && let Some(cid) = active_chart_id.as_deref()
            {
                let state_play = state.clone();
                let cid = cid.to_string();
                return song_row(
                    &app,
                    &state,
                    &entry.track,
                    SongRowLayout {
                        index: ix - 1,
                        rank: Some(entry.rank),
                        trend: has_trends.then(|| trend_cell(entry, cx)),
                        show_provider_badge: false,
                    },
                    None,
                    move |cx| {
                        state_play.update(cx, |s, cx| s.play_chart(active_pid, &cid, ix - 1, cx))
                    },
                    cx,
                );
            }
            page_status(&state, &list_load, &detail_load, cx)
        })
        .size_full()
        .into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn page_header(
    state: &Entity<AppState>,
    platforms: &[ProviderId],
    slots: usize,
    active_pid: ProviderId,
    list_load: &Load<Vec<ChartSummary>>,
    active_chart_id: Option<&str>,
    detail_load: &Load<Arc<Chart>>,
    has_trends: bool,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();

    let platform_tabs =
        h_flex()
            .gap_4()
            .flex_wrap()
            .flex_1()
            .min_w_0()
            .children(platforms.iter().copied().map(|pid| {
                let state = state.clone();
                let active = pid == active_pid;
                h_flex()
                    .id(SharedString::from(format!("charts-plat-{}", pid.key())))
                    .flex_none()
                    .gap_1p5()
                    .py_2()
                    .cursor_pointer()
                    .text_sm()
                    .border_b_2()
                    .border_color(if active {
                        theme.primary
                    } else {
                        transparent_black()
                    })
                    .when(active, |d| d.font_semibold().text_color(theme.foreground))
                    .when(!active, |d| {
                        d.text_color(theme.muted_foreground)
                            .hover(|d| d.text_color(theme.foreground))
                    })
                    .child(
                        provider_icon(pid)
                            .size(sz(15.))
                            .when(active, |d| d.text_color(rgb(pid.color()))),
                    )
                    .child(pid.name().into_owned())
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.select_chart_provider(pid, cx))
                    })
            }));
    let state_refresh = state.clone();
    let title_row = h_flex()
        .gap_3()
        .items_center()
        .child(
            div()
                .text_xl()
                .font_bold()
                .flex_none()
                .child(t!("charts.title")),
        )
        .child(platform_tabs)
        .when_some(
            list_load.ready().filter(|charts| !charts.is_empty()),
            |row, charts| {
                let choices: Vec<_> = charts
                    .iter()
                    .map(|chart| {
                        (
                            chart.id.clone(),
                            chart.name.clone(),
                            active_chart_id == Some(chart.id.as_str()),
                        )
                    })
                    .collect();
                let state = state.clone();
                row.child(
                    Button::new("charts-all")
                        .small()
                        .ghost()
                        .label(t!("charts.all"))
                        .icon(lucide("chevron-down"))
                        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, _| {
                            menu = menu.scrollable(true);
                            for (id, name, selected) in &choices {
                                let state = state.clone();
                                let id = id.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(name.clone())
                                        .checked(*selected)
                                        .on_click(move |_, _, cx| {
                                            state.update(cx, |s, cx| {
                                                s.select_chart(active_pid, id.clone(), cx)
                                            });
                                        }),
                                );
                            }
                            menu
                        }),
                )
            },
        )
        .child(
            Button::new("charts-page-refresh")
                .ghost()
                .small()
                .flex_none()
                .icon(lucide("refresh-cw"))
                .tooltip(t!("charts.refresh"))
                .on_click(move |_, _, cx| {
                    state_refresh.update(cx, |s, cx| s.refresh_active_chart(cx));
                }),
        );

    let charts_strip: AnyElement = match list_load {
        Load::Ready(charts) if !charts.is_empty() => h_flex()
            .id(SharedString::from(format!(
                "chart-strip-{}",
                active_pid.key()
            )))
            .w_full()
            .gap_1p5()
            .children(charts.iter().take(slots).enumerate().map(|(i, c)| {
                let c = if i + 1 == slots {
                    charts
                        .iter()
                        .skip(slots)
                        .find(|item| Some(item.id.as_str()) == active_chart_id)
                        .unwrap_or(c)
                } else {
                    c
                };
                let selected = active_chart_id == Some(c.id.as_str());
                chart_selector_card(state, active_pid, c, selected, cx)
            }))
            .into_any_element(),
        Load::Idle | Load::Loading => h_flex()
            .id("chart-strip-loading")
            .w_full()
            .gap_1p5()
            .overflow_hidden()
            .children((0..slots).map(|_| Skeleton::new().h(sz(52.)).flex_1().rounded_lg()))
            .into_any_element(),
        _ => div().into_any_element(),
    };

    let active_summary: Option<ChartSummary> = list_load.ready().and_then(|list| {
        active_chart_id
            .and_then(|id| list.iter().find(|c| c.id == id))
            .or_else(|| list.first())
            .cloned()
    });
    let ready_chart = detail_load.ready();
    let hero_bar: Option<AnyElement> = active_chart_id.map(|cid| {
        let summary = ready_chart.map(|c| &c.summary).or(active_summary.as_ref());
        let title = summary
            .map(|s| s.name.clone())
            .unwrap_or_else(|| active_pid.name().into_owned());
        let update_hint = summary.and_then(|s| s.update_hint.as_deref()).or_else(|| {
            active_summary
                .as_ref()
                .and_then(|s| s.update_hint.as_deref())
        });
        let play_count = summary
            .map(|s| s.play_count)
            .filter(|&n| n > 0)
            .or_else(|| active_summary.as_ref().map(|s| s.play_count))
            .unwrap_or(0);
        let track_count = ready_chart.map_or(0, |c| c.entries.len());
        let description = ready_chart
            .and_then(|c| c.description.as_deref())
            .map(|d| d.lines().next().unwrap_or("").trim())
            .filter(|s| !s.is_empty());

        let mut meta_parts = Vec::new();
        if let Some(hint) = update_hint.filter(|s| !s.is_empty()) {
            meta_parts.push(hint.to_string());
        }
        if track_count > 0 {
            let count_str = if track_count == 1 {
                t!("common.track_count_one", count = track_count).into_owned()
            } else {
                t!("common.track_count", count = track_count).into_owned()
            };
            meta_parts.push(count_str);
        }
        if play_count > 0 {
            meta_parts.push(t!("page.plays", count = format_count(play_count)).into_owned());
        }

        let state_play = state.clone();
        let state_shuffle = state.clone();
        let play_id = cid.to_string();
        let shuffle_id = cid.to_string();
        let empty = track_count == 0;

        h_flex()
            .gap_4()
            .items_center()
            .pt_1()
            .child(
                v_flex()
                    .gap_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("active-chart-title")
                            .text_lg()
                            .font_semibold()
                            .truncate()
                            .child(title)
                            .when_some(description.map(str::to_string), |d, desc| {
                                d.tooltip(move |window, cx| {
                                    Tooltip::new(desc.clone()).build(window, cx)
                                })
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(meta_parts.join(" · ")),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("charts-hero-play")
                            .primary()
                            .small()
                            .icon(own_icon(own::PLAY))
                            .label(t!("charts.play_all"))
                            .disabled(empty)
                            .on_click(move |_, _, cx| {
                                let id = play_id.clone();
                                state_play.update(cx, |s, cx| s.play_chart(active_pid, &id, 0, cx));
                            }),
                    )
                    .child(
                        Button::new("charts-hero-shuffle")
                            .outline()
                            .small()
                            .icon(lucide("shuffle"))
                            .label(t!("tracks.shuffle"))
                            .disabled(empty)
                            .on_click(move |_, _, cx| {
                                let id = shuffle_id.clone();
                                state_shuffle
                                    .update(cx, |s, cx| s.shuffle_chart(active_pid, &id, cx));
                            }),
                    ),
            )
            .into_any_element()
    });

    let show_cols = ready_chart.is_some_and(|c| !c.entries.is_empty());

    v_flex()
        .w_full()
        .px_8()
        .pt_4()
        .pb_1()
        .gap_3()
        .child(title_row)
        .child(charts_strip)
        .when_some(hero_bar, |d, bar| d.child(bar))
        .when(show_cols, |d| d.child(charts_column_header(has_trends, cx)))
        .into_any_element()
}

fn chart_selector_card(
    state: &Entity<AppState>,
    pid: ProviderId,
    chart: &ChartSummary,
    selected: bool,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let accent = MonoTheme::get(cx).accent();
    let brand_color = rgb(pid.color());
    let state = state.clone();
    let cid = chart.id.clone();

    let thumb: AnyElement = match chart.cover_url.as_deref() {
        Some(url) => cover(Some(url), 36., cx),
        None => div()
            .size(sz(36.))
            .flex_none()
            .rounded(sz(5.))
            .bg(brand_color.opacity(0.14))
            .text_color(brand_color)
            .flex()
            .items_center()
            .justify_center()
            .child(provider_icon(pid).size(sz(12.)))
            .into_any_element(),
    };

    h_flex()
        .id(SharedString::from(format!(
            "chart-card-{}-{}",
            pid.key(),
            chart.id
        )))
        .flex_1()
        .min_w_0()
        .max_w(sz(218.))
        .h(sz(52.))
        .px(sz(7.))
        .gap_2()
        .items_center()
        .rounded(sz(10.))
        .cursor_pointer()
        .border_1()
        .when(selected, |d| {
            d.bg(accent.opacity(0.10))
                .border_color(accent.opacity(0.42))
        })
        .when(!selected, |d| {
            d.bg(theme.secondary.opacity(0.35))
                .border_color(transparent_black())
                .hover(|h| {
                    h.bg(theme.secondary.opacity(0.75))
                        .border_color(theme.border)
                })
        })
        .on_click(move |_, _, cx| {
            let cid = cid.clone();
            state.update(cx, |s, cx| s.select_chart(pid, cid, cx));
        })
        .tooltip({
            let label = chart.name.clone();
            move |window, cx| Tooltip::new(label.clone()).build(window, cx)
        })
        .child(thumb)
        .child(
            div()
                .text_sm()
                .min_w_0()
                .truncate()
                .when(selected, |d| d.font_semibold().text_color(accent))
                .child(chart.name.clone()),
        )
        .into_any_element()
}

fn charts_column_header(has_trends: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .h(sz(26.))
        .px_2()
        .gap_4()
        .items_center()
        .text_xs()
        .text_color(theme.muted_foreground)
        .border_b_1()
        .border_color(theme.border)
        .child(div().w(sz(36.)).flex_none().text_center().child("#"))
        .when(has_trends, |d| {
            d.child(
                div()
                    .w(sz(52.))
                    .flex_none()
                    .text_center()
                    .child(t!("charts.col_trend")),
            )
        })
        .child(div().flex_1().min_w_0().child(t!("tracks.col_title")))
        .child(
            div()
                .w(relative(SONG_ALBUM_WIDTH))
                .flex_none()
                .child(t!("tracks.col_album")),
        )
        .child(
            div()
                .w(sz(40.))
                .flex_none()
                .text_center()
                .child(t!("tracks.col_liked")),
        )
        .child(
            div()
                .w(sz(52.))
                .flex_none()
                .text_right()
                .child(t!("tracks.col_duration")),
        )
        .child(div().w(sz(32.)).flex_none())
}

fn trend_cell(entry: &ChartEntry, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let content: AnyElement = match entry.trend {
        Some(RankTrend::Surge(pct)) => div()
            .text_xs()
            .font_semibold()
            .text_color(rgb(0xef4444))
            .child(format!("+{pct}%"))
            .into_any_element(),
        Some(RankTrend::New) => div()
            .px(sz(6.))
            .py(sz(1.))
            .rounded_full()
            .bg(rgb(0x10b981).opacity(0.14))
            .text_size(sz(10.))
            .font_bold()
            .text_color(rgb(0x10b981))
            .child(t!("charts.new_badge"))
            .into_any_element(),
        Some(RankTrend::Up(n)) => div()
            .text_xs()
            .font_medium()
            .text_color(rgb(0xef4444))
            .child(format!("↑{n}"))
            .into_any_element(),
        Some(RankTrend::Down(n)) => div()
            .text_xs()
            .text_color(theme.muted_foreground.opacity(0.7))
            .child(format!("↓{n}"))
            .into_any_element(),
        Some(RankTrend::Same) | None => div()
            .text_xs()
            .text_color(theme.muted_foreground.opacity(0.45))
            .child("—")
            .into_any_element(),
    };
    div()
        .w(sz(52.))
        .flex_none()
        .flex()
        .justify_center()
        .items_center()
        .child(content)
        .into_any_element()
}

fn page_status(
    state: &Entity<AppState>,
    list_load: &Load<Vec<ChartSummary>>,
    detail_load: &Load<Arc<Chart>>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    match (list_load, detail_load) {
        (Load::Failed(err), _) | (_, Load::Failed(err)) => {
            let state_retry = state.clone();
            v_flex()
                .py_16()
                .gap_3()
                .items_center()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::CircleAlert).large())
                .child(div().text_sm().child(err.clone()))
                .child(
                    Button::new("charts-page-retry")
                        .label(t!("common.retry"))
                        .outline()
                        .small()
                        .on_click(move |_, _, cx| {
                            state_retry.update(cx, |s, cx| s.refresh_active_chart(cx));
                        }),
                )
                .into_any_element()
        }
        (Load::Ready(list), _) if list.is_empty() => v_flex()
            .py_16()
            .items_center()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(t!("charts.empty"))
            .into_any_element(),
        (_, Load::Ready(chart)) if chart.entries.is_empty() => v_flex()
            .py_16()
            .items_center()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(t!("charts.empty"))
            .into_any_element(),
        _ => div()
            .py_16()
            .flex()
            .justify_center()
            .child(Spinner::new().large())
            .into_any_element(),
    }
}
