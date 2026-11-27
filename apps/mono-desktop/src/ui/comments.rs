//! Comments panel for the current track: highlighted + latest comments,
//! like (点赞) a comment, post a comment.

use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Comment, format_compact};

use super::MonoApp;
use super::player_bar::player_bar_height;
use super::widgets::{sz, thumb};
use crate::state::{AppState, Load};

/// "刚刚" / "5分钟前" / "3小时前" / "11-27" / "2023-05-01" (Beijing time).
fn relative_time(ms: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let secs = now.saturating_sub(ms) / 1000;
    if secs < 60 {
        return "刚刚".into();
    }
    if secs < 3600 {
        return format!("{}分钟前", secs / 60);
    }
    if secs < 86_400 {
        return format!("{}小时前", secs / 3600);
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

fn comment_row(state: &Entity<AppState>, c: &Comment, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let state = state.clone();
    let id = c.id.clone();
    let liked = c.liked;
    h_flex()
        .id(SharedString::from(format!("comment-{}", c.id)))
        .w_full()
        .px_5()
        .py_3()
        .gap_3()
        .items_start()
        .border_b_1()
        .border_color(theme.border.opacity(0.6))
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
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(c.user.nickname.clone()),
                )
                .child(div().text_sm().child(c.content.clone()))
                .when_some(c.reply_to.clone(), |d, (who, text)| {
                    d.child(
                        div()
                            .mt_1()
                            .px_3()
                            .py_2()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("@{who}：{text}")),
                    )
                })
                .child(
                    h_flex()
                        .mt_1()
                        .justify_between()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(match &c.location {
                            Some(loc) => format!("{} · {loc}", relative_time(c.time_ms)),
                            None => relative_time(c.time_ms),
                        })
                        .child(
                            h_flex()
                                .id("like")
                                .gap_1()
                                .items_center()
                                .cursor_pointer()
                                .when(liked, |d| d.text_color(theme.primary))
                                .hover(|d| d.text_color(theme.primary))
                                .on_click(move |_, _, cx| {
                                    state.update(cx, |s, cx| s.toggle_comment_like(&id, cx))
                                })
                                .child(Icon::new(IconName::ThumbsUp).xsmall())
                                .when(c.liked_count > 0, |d| {
                                    d.child(format_compact(c.liked_count))
                                }),
                        ),
                ),
        )
}

fn section_title(title: &str, cx: &App) -> impl IntoElement {
    div()
        .px_5()
        .pt_4()
        .pb_1()
        .text_sm()
        .font_semibold()
        .text_color(cx.theme().foreground)
        .child(title.to_string())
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
        }
    }

    pub(super) fn render_comments(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let state = self.state.clone();
        let s = self.state.read(cx);
        let comments = s.comments.clone();
        let loading_more = s.comments_loading_more;
        let title = s
            .current_track()
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let total = comments.ready().map(|c| c.total).unwrap_or(0);
        let input = self.comment_input.clone();

        let body: AnyElement = match &comments {
            Load::Ready(page) => v_flex()
                .when(!page.hot.is_empty(), |d| {
                    d.child(section_title("精彩评论", cx))
                        .children(page.hot.iter().map(|c| comment_row(&state, c, cx)))
                })
                .child(section_title(&format!("最新评论 ({total})"), cx))
                .children(page.comments.iter().map(|c| comment_row(&state, c, cx)))
                .when(page.comments.is_empty() && page.hot.is_empty(), |d| {
                    d.child(
                        div()
                            .py_16()
                            .text_center()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("还没有评论，来抢沙发吧"),
                    )
                })
                .when(page.has_more, |d| {
                    let state = state.clone();
                    d.child(
                        div().p_4().flex().justify_center().child(
                            Button::new("more-comments")
                                .outline()
                                .small()
                                .loading(loading_more)
                                .label("加载更多")
                                .on_click(move |_, _, cx| {
                                    state.update(cx, |s, cx| s.load_more_comments(cx))
                                }),
                        ),
                    )
                })
                .into_any_element(),
            Load::Failed(e) => div()
                .p_5()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(format!("评论加载失败：{e}"))
                .into_any_element(),
            _ => div()
                .py_16()
                .flex()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
        };

        div()
            .id("comments-panel")
            .absolute()
            .top(super::title_bar::title_bar_height())
            .right_0()
            .bottom(player_bar_height())
            .w(sz(420.))
            .occlude()
            .bg(theme.popover)
            .border_l_1()
            .border_color(theme.border)
            .shadow_lg()
            .child(
                v_flex()
                    .size_full()
                    .child(
                        h_flex()
                            .px_5()
                            .pt_4()
                            .pb_3()
                            .items_center()
                            .justify_between()
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_lg()
                                            .font_bold()
                                            .child(format!("评论 ({})", format_compact(total))),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(theme.muted_foreground)
                                            .child(title),
                                    ),
                            )
                            .child(
                                Button::new("close-comments")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Close)
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| {
                                            state.update(cx, |s, cx| s.toggle_comments(cx))
                                        }
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .px_5()
                            .pb_3()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&input).small()))
                            .child(
                                Button::new("send-comment")
                                    .primary()
                                    .small()
                                    .label("发布")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.submit_comment(input.clone(), window, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("comments-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .border_t_1()
                            .border_color(theme.border)
                            .pb_4()
                            .child(body),
                    ),
            )
    }
}
