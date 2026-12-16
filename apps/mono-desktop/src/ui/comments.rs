//! Comments for the current track, shown as a tab of the (dark, immersive)
//! now-playing page next to the lyrics.

use crate::theme::ThemeExt as _;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Comment, format_compact};
use rust_i18n::t;

use super::MonoApp;
use super::widgets::{sz, thumb};
use crate::state::{AppState, CommentView, Load};
use crate::theme::MonoTheme;

/// "19,430"
pub fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// "刚刚" / "5分钟前" / "3小时前" / "11-27" / "2023-05-01" (Beijing time).
fn relative_time(ms: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let secs = now.saturating_sub(ms) / 1000;
    if secs < 60 {
        return t!("comments.just_now").into_owned();
    }
    if secs < 3600 {
        return t!("comments.minutes_ago", n = secs / 60).into_owned();
    }
    if secs < 86_400 {
        return t!("comments.hours_ago", n = secs / 3600).into_owned();
    }
    let (y, m, d) = civil(ms as i64 / 1000 + 8 * 3600);
    let (ny, ..) = civil(now as i64 / 1000 + 8 * 3600);
    if y == ny {
        format!("{m:02}-{d:02}")
    } else {
        format!("{y}-{m:02}-{d:02}")
    }
}

/// Days-from-civil inverse (Howard Hinnant), on a unix timestamp.
fn civil(secs: i64) -> (i64, i64, i64) {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn comment_row(
    ink: Hsla,
    state: &Entity<AppState>,
    c: &Comment,
    accent: Hsla,
    can_write: bool,
) -> impl IntoElement {
    let state = state.clone();
    let id = c.id.clone();
    let liked = c.liked;
    h_flex()
        .id(SharedString::from(format!("comment-{}", c.id)))
        .w_full()
        .py_4()
        .gap_3()
        .items_start()
        .child(
            Avatar::new()
                .small()
                .name(c.user.nickname.clone())
                .when_some(c.user.avatar_url.clone(), |a, url| a.src(thumb(&url, 32.))),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1p5()
                .child(
                    div()
                        .text_sm()
                        .text_color(ink.opacity(0.55))
                        .child(c.user.nickname.clone()),
                )
                .child(
                    div()
                        .text_base()
                        .line_height(rems(1.6))
                        .text_color(ink.opacity(0.92))
                        .child(c.content.clone()),
                )
                .when_some(c.reply_to.clone(), |d, (who, text)| {
                    d.child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .bg(ink.opacity(0.06))
                            .text_sm()
                            .text_color(ink.opacity(0.6))
                            .child(format!("@{who}：{text}")),
                    )
                })
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .text_xs()
                        .text_color(ink.opacity(0.4))
                        .child(match (c.time_ms > 0, &c.location) {
                            (true, Some(loc)) => format!("{} · {loc}", relative_time(c.time_ms)),
                            (true, None) => relative_time(c.time_ms),
                            (false, Some(loc)) => loc.clone(),
                            (false, None) => String::new(),
                        })
                        .child(
                            h_flex()
                                .id("like")
                                .gap_1()
                                .px_2()
                                .py_1()
                                .rounded_full()
                                .items_center()
                                .when(can_write, |d| {
                                    d.cursor_pointer()
                                        .hover(|d| d.bg(ink.opacity(0.08)))
                                        .on_click(move |_, _, cx| {
                                            state.update(cx, |s, cx| s.toggle_comment_like(&id, cx))
                                        })
                                })
                                .text_color(if liked { accent } else { ink.opacity(0.5) })
                                .child(Icon::new(IconName::ThumbsUp).xsmall())
                                .when(c.liked_count > 0, |d| {
                                    d.child(format_compact(c.liked_count))
                                }),
                        ),
                ),
        )
}

/// A pill-shaped segmented chip used for 精彩 / 最新.
fn chip(
    ink: Hsla,
    id: &'static str,
    label: String,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_full()
        .text_sm()
        .cursor_pointer()
        .when(active, |d| d.bg(ink.opacity(0.16)).text_color(ink))
        .when(!active, |d| {
            d.text_color(ink.opacity(0.55))
                .hover(|d| d.text_color(ink.opacity(0.85)))
        })
        .on_click(on_click)
        .child(label)
}

impl MonoApp {
    pub(super) fn submit_comment(
        &mut self,
        input: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).value().to_string();
        let sent = self.state.update(cx, |s, cx| s.post_comment(text, cx));
        if sent {
            input.update(cx, |i, cx| i.set_value("", window, cx));
            // Show the new comment, which lands at the top of 最新.
            self.state
                .update(cx, |s, cx| s.set_comment_view(CommentView::Latest, cx));
            self.comments_scroll.set_offset(point(px(0.), px(0.)));
        }
    }

    /// The 评论 tab of the now-playing page.
    pub(super) fn render_comments_column(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let ink = white();
        let accent = MonoTheme::get(cx).accent();
        let state = self.state.clone();
        let s = self.state.read(cx);
        let view = s.comment_view;
        let comments = s.comments.clone();
        let loading_more = s.comments_loading_more;
        let can_write = s.current_track().is_some_and(|t| {
            s.provider_caps(t.key.provider)
                .has(mono_core::Capability::CommentWrite)
        });
        let input = self.comment_input.clone();

        // Infinite scroll for 最新: fetch the next page near the bottom.
        if let (CommentView::Latest, Load::Ready(page)) = (view, &comments) {
            let max = self.comments_scroll.max_offset().y;
            let at = -self.comments_scroll.offset().y;
            if page.has_more && !loading_more && max > px(0.) && max - at < px(600.) {
                let state = state.clone();
                cx.defer(move |cx| state.update(cx, |s, cx| s.load_more_comments(cx)));
            }
        }

        let (hot_n, total) = comments
            .ready()
            .map(|p| (p.hot.len(), p.total))
            .unwrap_or((0, 0));

        let list: AnyElement = match &comments {
            Load::Ready(page) => {
                let rows: Vec<&Comment> = match view {
                    CommentView::Hot if !page.hot.is_empty() => page.hot.iter().collect(),
                    _ => page.comments.iter().collect(),
                };
                v_flex()
                    .children(
                        rows.into_iter()
                            .map(|c| comment_row(ink, &state, c, accent, can_write)),
                    )
                    .when(page.hot.is_empty() && page.comments.is_empty(), |d| {
                        d.child(
                            div()
                                .py_16()
                                .text_center()
                                .text_sm()
                                .text_color(ink.opacity(0.5))
                                .child(if can_write {
                                    t!("comments.empty_hint")
                                } else {
                                    t!("comments.empty")
                                }),
                        )
                    })
                    .when(view == CommentView::Latest && page.has_more, |d| {
                        d.child(
                            div()
                                .py_6()
                                .flex()
                                .justify_center()
                                .child(Spinner::new().small().color(ink.opacity(0.6))),
                        )
                    })
                    .into_any_element()
            }
            Load::Failed(e) => div()
                .py_10()
                .text_sm()
                .text_color(ink.opacity(0.6))
                .child(t!("comments.load_failed", error = e).into_owned())
                .into_any_element(),
            _ => div()
                .py_16()
                .flex()
                .justify_center()
                .child(Spinner::new().color(ink.opacity(0.6)))
                .into_any_element(),
        };

        let hot_view = view == CommentView::Hot && hot_n > 0;
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                h_flex()
                    .gap_1()
                    .pb_2()
                    .when(hot_n > 0, |d| {
                        let state = state.clone();
                        d.child(chip(
                            ink,
                            "view-hot",
                            t!("comments.hot").into_owned(),
                            hot_view,
                            move |_, _, cx| {
                                state.update(cx, |s, cx| s.set_comment_view(CommentView::Hot, cx))
                            },
                        ))
                    })
                    .child({
                        let state = state.clone();
                        chip(
                            ink,
                            "view-latest",
                            t!("comments.latest", count = group_digits(total)).into_owned(),
                            !hot_view,
                            move |_, _, cx| {
                                state
                                    .update(cx, |s, cx| s.set_comment_view(CommentView::Latest, cx))
                            },
                        )
                    }),
            )
            .child(
                div()
                    .id("comments-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.comments_scroll)
                    .pr_2()
                    .child(list),
            )
            // Composer, pinned to the bottom like a chat box (only for platforms supporting writes).
            .when(can_write, |d| {
                d.child(
                    h_flex()
                        .mt_3()
                        .mb_4()
                        .h(sz(44.))
                        .pl_4()
                        .pr_1()
                        .gap_2()
                        .items_center()
                        .rounded_full()
                        .bg(ink.opacity(0.10))
                        .border_1()
                        .border_color(ink.opacity(0.08))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(ink)
                                .child(Input::new(&input).appearance(false).text_color(ink)),
                        )
                        .child(
                            div()
                                .id("send-comment")
                                .px_4()
                                .py_1p5()
                                .rounded_full()
                                .bg(accent)
                                .text_color(white())
                                .text_sm()
                                .cursor_pointer()
                                .hover(|d| d.opacity(0.9))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.submit_comment(input.clone(), window, cx)
                                }))
                                .child(t!("comments.publish")),
                        ),
                )
            })
            .into_any_element()
    }
}
