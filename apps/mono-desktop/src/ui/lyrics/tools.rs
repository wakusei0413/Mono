use std::time::Duration;

use gpui_kit::component::{StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Chapter, format_duration};
use rust_i18n::t;

use super::super::widgets::sz;
use crate::state::AppState;

pub(super) struct LyricToolsProps<'a> {
    pub(super) state: &'a Entity<AppState>,
    pub(super) lyric_offset_ms: i64,
    pub(super) has_translation: bool,
    pub(super) show_translation: bool,
    pub(super) has_romaji: bool,
    pub(super) show_romaji: bool,
}

pub(super) fn lyric_tools(props: LyricToolsProps<'_>) -> impl IntoElement {
    let LyricToolsProps {
        state,
        lyric_offset_ms,
        has_translation,
        show_translation,
        has_romaji,
        show_romaji,
    } = props;
    let ink = white();
    let offset_label = if lyric_offset_ms == 0 {
        "0.0s".to_string()
    } else {
        format!("{:+.1}s", lyric_offset_ms as f64 / 1000.0)
    };
    let st_tr = state.clone();
    let st_rm = state.clone();
    let st_minus = state.clone();
    let st_reset = state.clone();
    let st_plus = state.clone();
    h_flex()
        .absolute()
        .right_3()
        .bottom_3()
        .invisible()
        .group_hover("lyric-tools-region", |d| d.visible())
        .items_center()
        .gap_1()
        .p_1()
        .rounded_full()
        .bg(black().opacity(0.52))
        .border_1()
        .border_color(ink.opacity(0.15))
        .when(has_translation, |d| {
            d.child(
                div()
                    .id("lyric-toggle-tr")
                    .px_2p5()
                    .py_1()
                    .rounded_full()
                    .text_xs()
                    .cursor_pointer()
                    .when(show_translation, |el| {
                        el.bg(ink.opacity(0.18)).text_color(ink).font_semibold()
                    })
                    .when(!show_translation, |el| {
                        el.text_color(ink.opacity(0.60))
                            .hover(|el| el.bg(ink.opacity(0.10)).text_color(ink))
                    })
                    .on_click(move |_, _, cx| {
                        st_tr.update(cx, |s, cx| s.toggle_lyric_translation(cx))
                    })
                    .child(t!("lyrics.toggle_translation").into_owned()),
            )
        })
        .when(has_romaji, |d| {
            d.child(
                div()
                    .id("lyric-toggle-roma")
                    .px_2p5()
                    .py_1()
                    .rounded_full()
                    .text_xs()
                    .cursor_pointer()
                    .when(show_romaji, |el| {
                        el.bg(ink.opacity(0.18)).text_color(ink).font_semibold()
                    })
                    .when(!show_romaji, |el| {
                        el.text_color(ink.opacity(0.60))
                            .hover(|el| el.bg(ink.opacity(0.10)).text_color(ink))
                    })
                    .on_click(move |_, _, cx| st_rm.update(cx, |s, cx| s.toggle_lyric_romaji(cx)))
                    .child(t!("lyrics.toggle_romaji").into_owned()),
            )
        })
        .child(
            h_flex()
                .p_1()
                .gap_0p5()
                .items_center()
                .rounded_full()
                .bg(ink.opacity(0.08))
                .child(
                    div()
                        .id("lyric-offset-minus")
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .text_color(ink.opacity(0.65))
                        .hover(|el| el.bg(ink.opacity(0.12)).text_color(ink))
                        .on_click(move |_, _, cx| {
                            st_minus.update(cx, |s, cx| s.adjust_lyric_offset(-500, cx))
                        })
                        .child("−0.5s"),
                )
                .child(
                    div()
                        .id("lyric-offset-reset")
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .when(lyric_offset_ms != 0, |el| {
                            el.bg(ink.opacity(0.18)).text_color(ink).font_semibold()
                        })
                        .when(lyric_offset_ms == 0, |el| el.text_color(ink.opacity(0.5)))
                        .on_click(move |_, _, cx| {
                            st_reset.update(cx, |s, cx| s.reset_lyric_offset(cx))
                        })
                        .child(offset_label),
                )
                .child(
                    div()
                        .id("lyric-offset-plus")
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .text_color(ink.opacity(0.65))
                        .hover(|el| el.bg(ink.opacity(0.12)).text_color(ink))
                        .on_click(move |_, _, cx| {
                            st_plus.update(cx, |s, cx| s.adjust_lyric_offset(500, cx))
                        })
                        .child("+0.5s"),
                ),
        )
}

/// Scrollable chapter list for tracks that provide titled sections (e.g. Bilibili 分段章节).
pub(super) fn render_chapters_column(
    ink: Hsla,
    state: &Entity<AppState>,
    chapters: &[Chapter],
    active: Option<usize>,
    accent: Hsla,
) -> AnyElement {
    let mut rows: Vec<AnyElement> = Vec::with_capacity(chapters.len());
    for (i, ch) in chapters.iter().enumerate() {
        let is_active = Some(i) == active;
        let state = state.clone();
        let at = ch.start_ms;
        rows.push(
            h_flex()
                .id(("chapter", i))
                .items_center()
                .gap_3()
                .py_2p5()
                .px_3()
                .rounded_lg()
                .border_l_2()
                .border_color(if is_active {
                    accent
                } else {
                    transparent_black()
                })
                .when(is_active, |d| d.bg(ink.opacity(0.12)))
                .cursor_pointer()
                .hover(|s| s.bg(ink.opacity(if is_active { 0.16 } else { 0.06 })))
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| s.seek(Duration::from_millis(at), cx))
                })
                .child(
                    div()
                        .w(sz(24.))
                        .flex_none()
                        .text_xs()
                        .text_color(if is_active { accent } else { ink.opacity(0.4) })
                        .child(format!("{:02}", i + 1)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .when(is_active, |d| d.font_semibold())
                        .text_color(if is_active { ink } else { ink.opacity(0.82) })
                        .truncate()
                        .child(ch.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(ink.opacity(if is_active { 0.8 } else { 0.45 }))
                        .child(format_duration(at)),
                )
                .into_any_element(),
        );
    }
    div()
        .id("chapters-scroll")
        .size_full()
        .overflow_y_scroll()
        .child(v_flex().py_2().gap_1().children(rows))
        .into_any_element()
}
