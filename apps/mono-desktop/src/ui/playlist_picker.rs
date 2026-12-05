//! Dedicated "Add to Playlist" modal dialog.
//!
//! Keeps choosing an existing playlist and creating a new playlist cleanly
//! separated, with track preview, playlist artwork, track counts, and
//! one-click "我喜欢的音乐" toggling.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Capability, ProviderId, Track};
use rust_i18n::t;

use super::MonoApp;
use super::widgets::{cover, lucide, own_icon, provider_icon, sz};
use crate::assets::own;
use crate::state::AppState;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerMode {
    Pick,
    Create { hybrid: bool },
}

pub struct PlaylistPickerView {
    state: Entity<AppState>,
    track: Track,
    mode: PickerMode,
    name_input: Entity<InputState>,
    _sub: Subscription,
}

impl PlaylistPickerView {
    fn new(
        state: Entity<AppState>,
        track: Track,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("picker.placeholder")));
        let sub = cx.subscribe_in(
            &name_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_create(window, cx);
                }
            },
        );
        Self {
            state,
            track,
            mode: PickerMode::Pick,
            name_input,
            _sub: sub,
        }
    }

    fn switch_to_create(&mut self, hybrid: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = PickerMode::Create { hybrid };
        self.name_input.update(cx, |st, cx| st.focus(window, cx));
        cx.notify();
    }

    fn switch_to_pick(&mut self, cx: &mut Context<Self>) {
        self.mode = PickerMode::Pick;
        cx.notify();
    }

    fn submit_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        let hybrid = matches!(self.mode, PickerMode::Create { hybrid: true });
        let track = self.track.clone();
        let ok = if hybrid {
            self.state
                .update(cx, |s, cx| s.create_hybrid_playlist(name, Some(track), cx))
        } else {
            let pid = self.track.key.provider;
            self.state
                .update(cx, |s, cx| s.create_playlist(pid, name, Some(track), cx))
        };
        if ok {
            window.close_dialog(cx);
        }
    }

    fn render_track_banner(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let pid = self.track.key.provider;
        h_flex()
            .w_full()
            .p_3()
            .gap_3()
            .items_center()
            .rounded(theme.radius_lg)
            .bg(theme.secondary)
            .child(cover(self.track.album.cover_url.as_deref(), 44., cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .truncate()
                            .child(self.track.name.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(div().truncate().child(self.track.artist_names()))
                            .child(div().flex_none().child("·"))
                            .child(
                                h_flex()
                                    .flex_none()
                                    .gap_1()
                                    .items_center()
                                    .child(provider_icon(pid).size(sz(12.)))
                                    .child(pid.name()),
                            ),
                    ),
            )
    }

    fn render_pick_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let pid = self.track.key.provider;
        let s = self.state.read(cx);
        let caps = s.provider_caps(pid);
        let can_like = caps.has(Capability::Like);
        let can_write_provider = caps.has(Capability::PlaylistWrite)
            && (!caps.requires_login || s.account(pid).is_some_and(|a| a.user.is_some()));
        let liked = s.is_liked(&self.track);
        let liked_count = s
            .account(pid)
            .and_then(|a| a.liked_playlist())
            .map(|p| p.track_count);
        let hybrid_lists = s.hybrid_playlists.clone();
        let owned = if can_write_provider {
            s.owned_playlists(pid)
        } else {
            Vec::new()
        };
        let state = self.state.clone();
        let track = self.track.clone();

        let mut list = v_flex().w_full().gap_1();

        // 1. "我喜欢的音乐" quick row
        if can_like {
            let state_like = state.clone();
            let t_like = track.clone();
            list = list.child(
                h_flex()
                    .id("picker-liked")
                    .w_full()
                    .px_3()
                    .py_2()
                    .gap_3()
                    .items_center()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.list_hover))
                    .on_click(move |_, window, cx| {
                        let t = t_like.clone();
                        state_like.update(cx, |s, cx| s.toggle_like(&t, cx));
                        window.close_dialog(cx);
                    })
                    .child(
                        div()
                            .size(sz(42.))
                            .flex_none()
                            .rounded(sz(8.))
                            .bg(linear_gradient(
                                135.,
                                linear_color_stop(theme.primary.opacity(0.72), 0.),
                                linear_color_stop(theme.primary, 1.),
                            ))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(white())
                            .child(own_icon(own::HEART_FILL).size(sz(18.))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_sm().font_medium().child(t!("sidebar.liked")))
                            .when_some(liked_count.filter(|&c| c > 0), |d, c| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(t!("common.track_count", count = c)),
                                )
                            }),
                    )
                    .child(if liked {
                        Tag::primary()
                            .outline()
                            .small()
                            .child(t!("picker.liked_label"))
                            .into_any_element()
                    } else {
                        Icon::new(IconName::Heart)
                            .small()
                            .text_color(theme.muted_foreground)
                            .into_any_element()
                    }),
            );
        }

        // 2. Mono cross-platform hybrid playlists
        list = list.child(
            div()
                .px_3()
                .pt_3()
                .pb_1()
                .text_xs()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child(t!("picker.hybrid_playlists", count = hybrid_lists.len()).into_owned()),
        );
        if hybrid_lists.is_empty() {
            list = list.child(
                h_flex()
                    .id("picker-hybrid-empty-create")
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .gap_3()
                    .items_center()
                    .rounded(theme.radius)
                    .bg(theme.secondary.opacity(0.45))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.list_hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.switch_to_create(true, window, cx);
                    }))
                    .child(
                        div()
                            .size(sz(42.))
                            .flex_none()
                            .rounded(sz(8.))
                            .bg(theme.primary.opacity(0.14))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.primary)
                            .child(Icon::new(IconName::Plus).small()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .child(t!("picker.create_hybrid_now")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(t!("picker.hybrid_hint")),
                            ),
                    ),
            );
        } else {
            for (idx, pl) in hybrid_lists.into_iter().enumerate() {
                let state = state.clone();
                let pl_id = pl.id.clone();
                let t_add = track.clone();
                let cover_url = pl.tracks.iter().find_map(|t| t.album.cover_url.clone());
                list = list.child(
                    h_flex()
                        .id(("picker-hybrid", idx))
                        .group("picker-row")
                        .w_full()
                        .px_3()
                        .py_2()
                        .gap_3()
                        .items_center()
                        .rounded(theme.radius)
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.list_hover))
                        .on_click(move |_, window, cx| {
                            let pl_id = pl_id.clone();
                            let t_add = t_add.clone();
                            state.update(cx, |s, cx| {
                                s.add_track_to_hybrid_playlist(pl_id, t_add, cx)
                            });
                            window.close_dialog(cx);
                        })
                        .child(cover(cover_url.as_deref(), 42., cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_medium()
                                        .truncate()
                                        .child(pl.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(t!(
                                            "page.hybrid_subtitle",
                                            count = t!(
                                                "common.track_count",
                                                count = pl.tracks.len()
                                            )
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .invisible()
                                .group_hover("picker-row", |d| d.visible())
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(IconName::Plus).small()),
                        ),
                );
            }
        }

        // 3. Section label & list for the track's own platform playlists
        if can_write_provider {
            list = list.child(
                div()
                    .px_3()
                    .pt_3()
                    .pb_1()
                    .text_xs()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .child(t!("picker.my_playlists", count = owned.len()).into_owned()),
            );

            if owned.is_empty() {
                list = list.child(
                    v_flex()
                        .w_full()
                        .py_6()
                        .px_4()
                        .gap_2()
                        .items_center()
                        .rounded(theme.radius)
                        .bg(theme.secondary.opacity(0.5))
                        .child(
                            lucide("list-music")
                                .size(sz(24.))
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(
                                    t!("picker.no_playlists", provider = pid.name()).into_owned(),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground.opacity(0.8))
                                .child(t!("picker.create_hint")),
                        ),
                );
            } else {
                for (idx, pl) in owned.into_iter().enumerate() {
                    let state = state.clone();
                    let pl_id = pl.id.clone();
                    let t = track.clone();
                    list = list.child(
                        h_flex()
                            .id(("picker-pl", idx))
                            .group("picker-row")
                            .w_full()
                            .px_3()
                            .py_2()
                            .gap_3()
                            .items_center()
                            .rounded(theme.radius)
                            .cursor_pointer()
                            .hover(|d| d.bg(theme.list_hover))
                            .on_click(move |_, window, cx| {
                                let pl_id = pl_id.clone();
                                let t = t.clone();
                                state.update(cx, |s, cx| {
                                    s.add_track_to_playlist(pid, pl_id, t, cx)
                                });
                                window.close_dialog(cx);
                            })
                            .child(cover(pl.cover_url.as_deref(), 42., cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_medium()
                                            .truncate()
                                            .child(pl.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(t!(
                                                "common.track_count",
                                                count = pl.track_count
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .invisible()
                                    .group_hover("picker-row", |d| d.visible())
                                    .text_color(theme.muted_foreground)
                                    .child(Icon::new(IconName::Plus).small()),
                            ),
                    );
                }
            }
        }

        v_flex()
            .w_full()
            .gap_4()
            .child(
                div()
                    .id("playlist-picker-scroll")
                    .w_full()
                    .max_h(sz(340.))
                    .overflow_y_scroll()
                    .child(list),
            )
            .child(
                h_flex()
                    .w_full()
                    .pt_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("picker-go-create-hybrid")
                                    .outline()
                                    .icon(IconName::Plus)
                                    .label(t!("library.new_hybrid_playlist"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.switch_to_create(true, window, cx);
                                    })),
                            )
                            .when(can_write_provider, |h| {
                                h.child(
                                    Button::new("picker-go-create")
                                        .outline()
                                        .icon(IconName::Plus)
                                        .label(pid.name())
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.switch_to_create(false, window, cx);
                                        })),
                                )
                            }),
                    )
                    .child(
                        Button::new("picker-cancel")
                            .ghost()
                            .label(t!("common.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    }

    fn render_create_body(&self, hybrid: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let pid = self.track.key.provider;
        let is_empty = self.name_input.read(cx).value().trim().is_empty();
        let heading = if hybrid {
            t!("settings.new_hybrid_playlist").into_owned()
        } else if pid == ProviderId::Local {
            t!("settings.new_local_playlist").into_owned()
        } else {
            t!("settings.new_provider_playlist", provider = pid.name()).into_owned()
        };

        v_flex()
            .w_full()
            .gap_4()
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("picker-back")
                            .self_start()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .cursor_pointer()
                            .hover(|d| d.text_color(theme.foreground))
                            .on_click(cx.listener(|this, _, _, cx| this.switch_to_pick(cx)))
                            .child(Icon::new(IconName::ChevronLeft).xsmall())
                            .child(t!("picker.back_to_playlists")),
                    )
                    .child(div().text_sm().font_semibold().child(heading))
                    .child(Input::new(&self.name_input))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t!("picker.auto_add_hint", name = self.track.name).into_owned()),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .pt_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("picker-create-back")
                            .outline()
                            .label(t!("common.back"))
                            .on_click(cx.listener(|this, _, _, cx| this.switch_to_pick(cx))),
                    )
                    .child(
                        Button::new("picker-create-submit")
                            .primary()
                            .disabled(is_empty)
                            .label(t!("common.create_and_add"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_create(window, cx);
                            })),
                    ),
            )
    }
}

impl Render for PlaylistPickerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_4()
            .pt_1()
            .child(self.render_track_banner(cx))
            .child(match self.mode {
                PickerMode::Pick => self.render_pick_body(cx).into_any_element(),
                PickerMode::Create { hybrid } => {
                    self.render_create_body(hybrid, cx).into_any_element()
                }
            })
    }
}

impl MonoApp {
    /// Open the dedicated "添加到歌单" modal dialog for `track`.
    /// Works for every platform (via Mono cross-platform hybrid playlists, plus
    /// native playlists when the track's own platform supports writing).
    pub(super) fn open_add_to_playlist(
        &mut self,
        track: Track,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let view = cx.new(|cx| PlaylistPickerView::new(state, track, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t!("picker.add_title"))
                .w(sz(460.))
                .child(view.clone())
        });
    }
}
