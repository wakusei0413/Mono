//! Search-box dropdown: hot searches while the box is empty, autocomplete
//! while typing. Both come from the primary platform (the lead one).

use std::time::Duration;

use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;

use super::MonoApp;
use super::lyrics::BoundsCell;
use super::motion::SpringValue;
use super::widgets::sz;
use crate::state::{Load, Route};

/// Wait this long after the last keystroke before asking for suggestions.
const DEBOUNCE: Duration = Duration::from_millis(180);
/// Keep the dropdown briefly after the input blurs, so a press on an entry
/// (which blurs the input first) still lands.
const BLUR_GRACE: Duration = Duration::from_millis(160);

pub struct SearchBox {
    open: bool,
    reveal: SpringValue,
    /// Keyword the dropdown currently shows (trimmed input text).
    keyword: String,
    /// Input bounds, written while painting the title bar.
    pub bounds: BoundsCell,
    _pending: Option<Task<()>>,
}

impl Default for SearchBox {
    fn default() -> Self {
        Self {
            open: false,
            reveal: SpringValue::critically_damped(42.),
            keyword: String::new(),
            bounds: Default::default(),
            _pending: None,
        }
    }
}

impl MonoApp {
    pub(super) fn search_focused(&mut self, cx: &mut Context<Self>) {
        self.search_box.open = true;
        self.search_box._pending = None;
        let kw = self.search.read(cx).value().trim().to_string();
        self.search_box.keyword = kw.clone();
        self.state
            .update(cx, |s, cx| s.request_suggestions(&kw, cx));
        cx.notify();
    }

    pub(super) fn search_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kw = self.search.read(cx).value().trim().to_string();
        self.search_box.open = true;
        if kw.is_empty() {
            // Back to hot searches right away (usually cached).
            self.search_box.keyword.clear();
            self.search_box._pending = None;
            self.state.update(cx, |s, cx| s.request_suggestions("", cx));
            cx.notify();
            return;
        }
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| {
                this.search_box.keyword = kw.clone();
                this.state
                    .update(cx, |s, cx| s.request_suggestions(&kw, cx));
                cx.notify();
            });
        });
        self.search_box._pending = Some(task);
    }

    pub(super) fn search_blurred(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(BLUR_GRACE).await;
            let _ = this.update(cx, |this, cx| this.close_search_dropdown(cx));
        });
        self.search_box._pending = Some(task);
    }

    pub(super) fn close_search_dropdown(&mut self, cx: &mut Context<Self>) {
        if self.search_box.open {
            self.search_box.open = false;
            cx.notify();
        }
    }

    /// Search for a dropdown entry.
    fn pick_suggestion(&mut self, kw: String, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |s, cx| s.set_value(kw.clone(), window, cx));
        self.search_box.open = false;
        self.search_box._pending = None;
        self.focus.focus(window, cx);
        self.state
            .update(cx, |s, cx| s.navigate(Route::Search(kw), cx));
        cx.notify();
    }

    pub(super) fn render_search_dropdown(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let bounds = self.search_box.bounds.get()?;
        let closing_progress =
            (!self.search_box.open).then(|| self.search_box.reveal.sample(0., window));
        if closing_progress.is_some() && !self.search_box.reveal.is_moving() {
            return None;
        }
        let s = self.state.read(cx);
        let kw = self.search_box.keyword.clone();
        let hot = kw.is_empty();
        let primary = s.primary();
        let items = match s.suggestions(&kw) {
            Load::Ready(list) => Some(list),
            Load::Loading | Load::Idle => None,
            Load::Failed(_) => Some(Vec::new()),
        };
        // No hot searches: no dropdown. (A typed keyword always offers
        // "搜索 …", even without suggestions.)
        let open = self.search_box.open && !(hot && items.as_ref().is_some_and(Vec::is_empty));
        let progress = closing_progress
            .unwrap_or_else(|| self.search_box.reveal.sample(f32::from(open), window))
            .clamp(0., 1.);
        if !open && !self.search_box.reveal.is_moving() {
            return None;
        }
        let theme = cx.theme();
        let accent = theme.primary;
        let muted = theme.muted_foreground;

        let row = |id: String, kw: String| {
            div()
                .id(SharedString::from(id))
                .px_3()
                .py(sz(7.))
                .rounded(sz(6.))
                .when(open, |d| {
                    d.cursor_pointer()
                        .hover(|d| d.bg(theme.secondary))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.pick_suggestion(kw.clone(), window, cx)
                            }),
                        )
                })
        };

        let mut list = v_flex().gap(sz(2.));
        if hot {
            list = list.child(
                div()
                    .px_3()
                    .pt_1()
                    .pb_1()
                    .text_xs()
                    .text_color(muted)
                    .child(t!("search_box.hot", provider = primary.name()).into_owned()),
            );
        } else {
            list = list.child(
                row(format!("sugg-search-{kw}"), kw.clone()).child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .text_sm()
                        .child(Icon::new(IconName::Search).size(sz(14.)).text_color(muted))
                        .child(t!("search_box.search"))
                        .child(div().text_color(accent).truncate().child(kw.clone())),
                ),
            );
        }
        match items {
            None => {
                list = list.child(
                    div()
                        .py_3()
                        .flex()
                        .justify_center()
                        .child(Spinner::new().small()),
                );
            }
            Some(items) => {
                for (i, word) in items.into_iter().enumerate() {
                    let rank = div()
                        .w(sz(18.))
                        .flex_none()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(if i < 3 { accent } else { muted })
                        .child((i + 1).to_string());
                    list = list.child(
                        row(format!("sugg-{i}-{word}"), word.clone()).child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .text_sm()
                                .when(hot, |d| d.child(rank))
                                .when(!hot, |d| {
                                    d.child(
                                        Icon::new(IconName::Search).size(sz(14.)).text_color(muted),
                                    )
                                })
                                .child(div().truncate().child(word)),
                        ),
                    );
                }
            }
        }

        let top = bounds.origin.y + bounds.size.height + sz(6.);
        Some(
            div()
                .id("search-dropdown")
                .when(open, |d| d.occlude().overflow_y_scroll())
                .absolute()
                .left(bounds.origin.x)
                .top(top - sz(6.) * (1. - progress))
                .opacity(progress)
                .w(bounds.size.width)
                .max_h(sz(420.))
                .p_1()
                .rounded(sz(10.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .shadow_lg()
                .child(list)
                .into_any_element(),
        )
    }
}
