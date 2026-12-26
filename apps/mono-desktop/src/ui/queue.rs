//! Play queue as a floating card: slides in from the right, closes on an
//! outside click or Esc. Frosted dark on the now-playing page, a light
//! elevated card elsewhere. No dimming backdrop (it left a visible seam
//! under the title bar), so the card reads as a popover, not a page.

use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Track, format_duration};
use rust_i18n::t;

use super::MonoApp;
use super::player_bar::player_bar_height;
use super::widgets::{cover, lucide, sz};
use crate::state::AppState;

const CARD_W: f32 = 380.;
const MARGIN: f32 = 12.;
const LIST_PADDING: Pixels = px(8.);
const CARD_BORDER: Pixels = px(1.);

#[derive(Clone, Copy)]
struct Palette {
    bg: Hsla,
    fg: Hsla,
    muted: Hsla,
    hover: Hsla,
    active: Hsla,
    border: Hsla,
    /// Background of the dragged-row preview.
    drag_bg: Hsla,
}

/// A queue row being dragged to a new position.
#[derive(Clone)]
struct QueueDrag {
    from: usize,
    name: SharedString,
    bg: Hsla,
    fg: Hsla,
}

impl Render for QueueDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1p5()
            .max_w(sz(260.))
            .truncate()
            .rounded_lg()
            .shadow_lg()
            .text_sm()
            .bg(self.bg)
            .text_color(self.fg)
            .child(self.name.clone())
    }
}

#[allow(clippy::too_many_arguments)]
fn row(
    state: &Entity<AppState>,
    i: usize,
    t: &Track,
    is_current: bool,
    playing: bool,
    accent: Hsla,
    p: &Palette,
    cx: &App,
) -> impl IntoElement {
    let play_state = state.clone();
    let remove_state = state.clone();
    let drop_state = state.clone();
    let (fg, muted) = (p.fg, p.muted);
    h_flex()
        .id(SharedString::from(format!("q-{i}-{}", t.id())))
        // Virtual rows are independent layout roots and need a definite width.
        .w(sz(CARD_W) - (LIST_PADDING + CARD_BORDER) * 2.)
        .group("qrow")
        .relative()
        .px_3()
        .py_2()
        .gap_3()
        .rounded_lg()
        .items_center()
        .cursor_pointer()
        .when(is_current, |r| r.bg(p.active))
        .hover(|r| r.bg(p.hover))
        .on_click(move |_, _, cx| play_state.update(cx, |s, cx| s.play_queue_index(i, cx)))
        // Drag to reorder: the highlighted row is where it will land.
        .on_drag(
            QueueDrag {
                from: i,
                name: t.name.clone().into(),
                bg: p.drag_bg,
                fg: p.fg,
            },
            |d, _, _, cx| cx.new(|_| d.clone()),
        )
        .drag_over::<QueueDrag>(move |style, d, _, _| {
            if d.from == i {
                style
            } else {
                style.bg(accent.opacity(0.18))
            }
        })
        .on_drop(move |d: &QueueDrag, _, cx| {
            let from = d.from;
            drop_state.update(cx, |s, cx| s.move_in_queue(from, i, cx))
        })
        .child(cover(t.album.cover_url.as_deref(), 40., cx))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_1p5()
                        .min_w_0()
                        .when(is_current && playing, |h| {
                            h.child(lucide("volume-2").xsmall().text_color(accent).flex_none())
                        })
                        .child(
                            div()
                                .min_w_0()
                                .text_sm()
                                .truncate()
                                .when(is_current, |d| d.text_color(accent).font_semibold())
                                .child(t.name.clone()),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .truncate()
                        .text_color(muted)
                        .child(t.artist_names()),
                ),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(muted)
                .group_hover("qrow", |d| d.invisible())
                .child(format_duration(t.duration_ms)),
        )
        .child(
            div()
                .id("rm")
                .absolute()
                .right_2()
                .p_1()
                .rounded_md()
                .invisible()
                .group_hover("qrow", |d| d.visible())
                .text_color(muted)
                .hover(|d| d.text_color(fg))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    remove_state.update(cx, |s, cx| s.remove_from_queue(i, cx))
                })
                .child(Icon::new(IconName::Close).xsmall()),
        )
}

impl MonoApp {
    /// `progress` is the card's visible fraction (0..=1) for the slide;
    /// `dark` follows the now-playing page.
    pub(super) fn render_queue(
        &mut self,
        progress: f32,
        dark: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let s = self.state.read(cx);
        let count = s.queue.tracks().len();
        let current = s.queue.current_index();
        let playing = s.is_playing();
        let autoplay = s.settings.autoplay;
        let state = self.state.clone();
        let accent = theme.primary;

        // Keep the virtual list's item count in step with the queue. Only the
        // rows inside the viewport are built each frame, so the drawer's slide
        // animation never has to rebuild a long queue from scratch.
        if self.queue_drawer.list.item_count() != count {
            self.queue_drawer
                .list
                .reset_with_uniform_height(count, sz(64.));
        }

        let p = if dark {
            Palette {
                bg: Hsla::from(rgb(0x1a1b1f)).opacity(0.97),
                fg: white(),
                muted: white().opacity(0.5),
                hover: white().opacity(0.07),
                active: white().opacity(0.10),
                border: white().opacity(0.10),
                drag_bg: Hsla::from(rgb(0x2a2b30)),
            }
        } else {
            Palette {
                bg: theme.popover,
                fg: theme.foreground,
                muted: theme.muted_foreground,
                hover: theme.list_hover,
                active: theme.list_active,
                border: theme.border,
                drag_bg: theme.popover,
            }
        };
        // Slide fully off-screen (card + margin) when closed.
        let offset = sz(CARD_W + MARGIN * 2.) * (1.0 - progress);

        div()
            .id("queue-layer")
            .absolute()
            // Below the title bar, so window controls stay usable.
            .top(super::title_bar::title_bar_height())
            .left_0()
            .right_0()
            .bottom(player_bar_height())
            .overflow_hidden()
            // Transparent click-catcher: an outside click closes the card.
            .child(
                div()
                    .id("queue-outside")
                    .absolute()
                    .size_full()
                    .on_mouse_down(MouseButton::Left, {
                        let state = state.clone();
                        move |_, _, cx| state.update(cx, |s, cx| s.close_overlay(cx))
                    }),
            )
            .child(
                v_flex()
                    .id("queue-card")
                    .occlude()
                    .absolute()
                    .top(sz(4.))
                    .bottom(sz(MARGIN))
                    .right(sz(MARGIN) - offset)
                    .w(sz(CARD_W))
                    .opacity(super::motion::lerp(0.84, 1., progress))
                    .rounded(sz(16.))
                    .overflow_hidden()
                    .bg(p.bg)
                    .text_color(p.fg)
                    .border(CARD_BORDER)
                    .border_color(p.border)
                    .shadow_2xl()
                    // Header: title + count left, actions right, one baseline.
                    .child(
                        h_flex()
                            .px_5()
                            .py_4()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_baseline()
                                    .child(div().text_lg().font_bold().child(t!("queue.title")))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(p.muted)
                                            .child(t!("common.track_count", count = count)),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .when(count > 0, |d| {
                                        let state = state.clone();
                                        d.child(
                                            div()
                                                .id("clear-queue")
                                                .px_2()
                                                .py_1()
                                                .rounded_md()
                                                .text_sm()
                                                .text_color(p.muted)
                                                .cursor_pointer()
                                                .hover(|d| d.bg(p.hover).text_color(p.fg))
                                                .on_click(move |_, _, cx| {
                                                    state.update(cx, |s, cx| s.clear_queue(cx))
                                                })
                                                .child(t!("common.clear")),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("close-queue")
                                            .p_1p5()
                                            .rounded_md()
                                            .text_color(p.muted)
                                            .cursor_pointer()
                                            .hover(|d| d.bg(p.hover).text_color(p.fg))
                                            .on_click({
                                                let state = state.clone();
                                                move |_, _, cx| {
                                                    state.update(cx, |s, cx| s.close_overlay(cx))
                                                }
                                            })
                                            .child(Icon::new(IconName::Close).small()),
                                    ),
                            ),
                    )
                    .child(div().h(px(1.)).mx_5().bg(p.border))
                    .child(
                        div()
                            .id("queue-scroll")
                            .flex_1()
                            .min_h_0()
                            .px(LIST_PADDING)
                            .py_2()
                            .when(count == 0, |d| {
                                d.child(
                                    v_flex()
                                        .py_20()
                                        .items_center()
                                        .gap_2()
                                        .text_color(p.muted)
                                        .child(lucide("list-music").size(sz(32.)))
                                        .child(div().text_sm().child(t!("queue.empty"))),
                                )
                            })
                            .child(
                                list(self.queue_drawer.list.clone(), {
                                    let state = state.clone();
                                    move |ix, _, cx| {
                                        let Some(track) = state.read(cx).queue.tracks().get(ix)
                                        else {
                                            return div().into_any_element();
                                        };
                                        row(
                                            &state,
                                            ix,
                                            track,
                                            current == Some(ix),
                                            playing,
                                            accent,
                                            &p,
                                            cx,
                                        )
                                        .into_any_element()
                                    }
                                })
                                .size_full(),
                            ),
                    )
                    // Footer: continue with similar songs when the queue ends.
                    .child(div().h(px(1.)).mx_5().bg(p.border))
                    .child(
                        h_flex()
                            .px_5()
                            .py_3()
                            .gap_3()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .min_w_0()
                                    .text_sm()
                                    .text_color(p.muted)
                                    .child(lucide("radio").small())
                                    .child(div().truncate().child(t!("queue.autoplay"))),
                            )
                            .child({
                                let state = state.clone();
                                Switch::new("queue-autoplay").checked(autoplay).on_click(
                                    move |on, _, cx| {
                                        let on = *on;
                                        state.update(cx, |s, cx| s.set_autoplay(on, cx))
                                    },
                                )
                            }),
                    ),
            )
    }
}
