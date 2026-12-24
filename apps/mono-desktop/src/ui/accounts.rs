//! Standalone music-platform accounts window.
//!
//! Master-detail layout: a calm platform rail on the left and a focused,
//! single-platform account workspace on the right.

use std::collections::HashMap;

use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme, Sizable as _, StyledExt as _, TitleBar, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Capability, ProviderId};
use rust_i18n::t;

use crate::state::{AppEvent, AppState};

use super::CloseAccounts;
use super::account_transfer::open_transfer_dialog;
use super::login::open_login_dialog;
use super::widgets::{lucide, mono_logo, provider_icon, sz, thumb};

fn platform_badge(id: ProviderId, box_size: f32, radius: f32, icon_size: f32) -> Div {
    div()
        .size(sz(box_size))
        .flex_none()
        .rounded(sz(radius))
        .bg(rgb(id.color()))
        .flex()
        .items_center()
        .justify_center()
        .text_color(white())
        .child(provider_icon(id).size(sz(icon_size)))
}

fn online_providers(s: &AppState) -> Vec<ProviderId> {
    s.available_providers()
        .into_iter()
        .filter(|&id| s.provider_caps(id).requires_login)
        .collect()
}

/// Standalone accounts window sharing `AppState` and `LruImageCache` with the main window.
pub(super) struct AccountsWindow {
    selected: ProviderId,
    state: Entity<AppState>,
    image_cache: Entity<crate::image_cache::LruImageCache>,
    focus: FocusHandle,
    smooth_scroll: crate::smooth_scroll::SmoothScroll,
    _touch: Option<crate::touch::WindowsTouch>,
    _subscriptions: Vec<Subscription>,
}

impl AccountsWindow {
    pub(super) fn new(
        state: Entity<AppState>,
        image_cache: Entity<crate::image_cache::LruImageCache>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.set_window_title(&format!("{} - Mono", t!("accounts.title")));
        window.on_window_should_close(cx, |window, _| {
            window.remove_window();
            false
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);

        let selected = {
            let s = state.read(cx);
            let providers = online_providers(s);
            let primary = s.primary();
            if providers.contains(&primary) {
                primary
            } else {
                providers.first().copied().unwrap_or(ProviderId::NetEase)
            }
        };

        let subscriptions = vec![
            cx.observe_in(&state, window, |_, _, _, cx| cx.notify()),
            cx.subscribe_in(
                &state,
                window,
                |_, _, event: &AppEvent, window, cx| match event {
                    AppEvent::Notify(msg) if window.is_window_active() => {
                        window.push_notification(Notification::new().message(msg.clone()), cx);
                    }
                    AppEvent::Error(msg) if window.is_window_active() => {
                        window.push_notification(Notification::error(msg.clone()), cx);
                    }
                    AppEvent::LanguageChanged => {
                        window.set_window_title(&format!("{} - Mono", t!("accounts.title")));
                        cx.notify();
                    }
                    _ => {}
                },
            ),
        ];

        Self {
            selected,
            state,
            image_cache,
            focus,
            smooth_scroll: Default::default(),
            _touch: crate::touch::WindowsTouch::install(window, cx),
            _subscriptions: subscriptions,
        }
    }

    fn render_rail(&self, providers: &[ProviderId], cx: &mut Context<Self>) -> AnyElement {
        let s = self.state.read(cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let primary_provider = s.primary();

        let connected_count = providers
            .iter()
            .filter(|&&id| {
                s.account(id)
                    .is_some_and(|a| a.user.is_some() && !a.expired)
            })
            .count();

        let items = providers.iter().map(|&id| {
            let is_selected = self.selected == id;
            let caps = s.provider_caps(id);
            let profiles = s.profiles(id);
            let account = s.account(id);
            let restoring = account.is_some_and(|a| a.restoring);
            let expired = account.is_some_and(|a| a.expired);
            let active_user = profiles.iter().find(|(_, active)| *active).map(|(u, _)| *u);
            let is_home = caps.has(Capability::Home) && id == primary_provider;

            let (subtitle, subtitle_color, status_dot) = if profiles.is_empty() {
                (t!("accounts.not_connected").into_owned(), muted, None)
            } else if restoring {
                (t!("settings.restoring").into_owned(), muted, None)
            } else if expired {
                (
                    t!("accounts.expired_short").into_owned(),
                    theme.warning,
                    Some(theme.warning),
                )
            } else if let Some(user) = active_user {
                let text = if profiles.len() > 1 {
                    t!(
                        "accounts.active_with_count",
                        name = user.nickname.as_str(),
                        count = profiles.len()
                    )
                    .into_owned()
                } else {
                    user.nickname.clone()
                };
                (text, muted, Some(theme.success.opacity(0.85)))
            } else {
                (
                    t!("accounts.saved_count", count = profiles.len()).into_owned(),
                    muted,
                    None,
                )
            };

            h_flex()
                .id(SharedString::from(format!("rail-{}", id.key())))
                .w_full()
                .px_2p5()
                .py_2()
                .gap_2p5()
                .items_center()
                .rounded(theme.radius)
                .cursor_pointer()
                .when(is_selected, |d| d.bg(theme.sidebar_accent))
                .when(!is_selected, |d| {
                    d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.55)))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.selected != id {
                        this.selected = id;
                        cx.notify();
                    }
                }))
                .child(platform_badge(id, 30., 8., 16.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(sz(1.))
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .truncate()
                                        .text_sm()
                                        .when(is_selected, |d| d.font_semibold())
                                        .when(!is_selected, |d| d.font_medium())
                                        .child(id.name()),
                                )
                                .when(is_home, |d| {
                                    d.child(
                                        lucide("house")
                                            .xsmall()
                                            .flex_none()
                                            .text_color(theme.primary.opacity(0.85)),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(subtitle_color)
                                .child(subtitle),
                        ),
                )
                .when_some(status_dot, |d, color| {
                    d.child(div().size(sz(7.)).flex_none().rounded_full().bg(color))
                })
        });

        v_flex()
            .w(sz(244.))
            .flex_none()
            .h_full()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("accounts-rail-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(v_flex().w_full().p_3().gap_1().children(items)),
            )
            .child(
                div()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(theme.border.opacity(0.6))
                    .text_xs()
                    .text_color(muted)
                    .child(
                        t!(
                            "accounts.connected_summary",
                            connected = connected_count,
                            total = providers.len()
                        )
                        .into_owned(),
                    ),
            )
            .into_any_element()
    }

    fn render_detail(&self, id: ProviderId, cx: &mut Context<Self>) -> AnyElement {
        let s = self.state.read(cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let caps = s.provider_caps(id);
        let profiles = s.profiles(id);
        let account = s.account(id);
        let is_home = caps.has(Capability::Home) && id == s.primary();

        // Hero subtitle
        let hero_subtitle = match profiles.len() {
            0 => t!("accounts.hero_empty_hint").into_owned(),
            1 => t!("accounts.hero_one_account").into_owned(),
            n => t!("accounts.hero_multi_accounts", count = n).into_owned(),
        };

        // Platform hero header
        let mut hero = h_flex()
            .w_full()
            .items_center()
            .gap_3p5()
            .child(platform_badge(id, 48., 13., 26.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_xl().font_bold().truncate().child(id.name()))
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .truncate()
                            .child(hero_subtitle),
                    ),
            );

        if caps.has(Capability::Home) {
            if is_home {
                hero = hero.child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_1p5()
                        .px_2p5()
                        .py_1()
                        .rounded_full()
                        .bg(theme.primary.opacity(0.10))
                        .text_color(theme.primary)
                        .text_xs()
                        .font_medium()
                        .child(lucide("house").xsmall())
                        .child(t!("settings.home_source")),
                );
            } else {
                let state = self.state.clone();
                hero = hero.child(
                    Button::new(SharedString::from(format!("set-home-{}", id.key())))
                        .small()
                        .outline()
                        .icon(lucide("house"))
                        .label(t!("accounts.use_as_home"))
                        .tooltip(t!("settings.set_home_source"))
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| s.set_primary(id, cx));
                        }),
                );
            }
        }

        // Body: either warm empty state or grouped account list + add button
        let content: AnyElement = if profiles.is_empty() {
            let state = self.state.clone();
            v_flex()
                .w_full()
                .items_center()
                .justify_center()
                .px_6()
                .py_10()
                .gap_3()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.35))
                .child(
                    div()
                        .size(sz(44.))
                        .rounded_full()
                        .bg(theme.secondary)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(muted)
                        .child(lucide("users").size(sz(20.))),
                )
                .child(
                    div()
                        .text_base()
                        .font_semibold()
                        .child(t!("accounts.empty_title", provider = id.name()).into_owned()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .text_center()
                        .max_w(sz(320.))
                        .child(t!("accounts.empty_desc")),
                )
                .child(
                    div().pt_1().child(
                        Button::new(SharedString::from(format!("empty-login-{}", id.key())))
                            .primary()
                            .icon(lucide("plus"))
                            .label(t!("accounts.sign_in_cta"))
                            .on_click(move |_, window, cx| {
                                open_login_dialog(state.clone(), id, window, cx)
                            }),
                    ),
                )
                .into_any_element()
        } else {
            // Detect duplicate nicknames so we only show a disambiguator when actually needed.
            let mut name_counts: HashMap<String, usize> = HashMap::new();
            for (user, _) in &profiles {
                *name_counts.entry(user.nickname.to_lowercase()).or_default() += 1;
            }

            let mut list_card = v_flex()
                .w_full()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .overflow_hidden();

            for (idx, (user, active)) in profiles.iter().enumerate() {
                let active = *active;
                let uid = user.id.clone();
                let nickname = user.nickname.clone();
                let duplicate_name = name_counts
                    .get(&nickname.to_lowercase())
                    .copied()
                    .unwrap_or(0)
                    > 1;
                let key = format!("{}-{}", id.key(), uid);
                let confirm_name = if duplicate_name {
                    format!("{nickname} ({uid})")
                } else {
                    nickname.clone()
                };

                let restoring = active && account.is_some_and(|a| a.restoring);
                let expired = active && account.is_some_and(|a| a.expired || a.user.is_none());

                let status_line: AnyElement = if restoring {
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("settings.restoring"))
                        .into_any_element()
                } else if expired {
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .text_xs()
                        .text_color(theme.warning)
                        .child(div().size(sz(6.)).rounded_full().bg(theme.warning))
                        .child(t!("accounts.expired_hint"))
                        .into_any_element()
                } else if active {
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .text_xs()
                        .text_color(muted)
                        .child(div().size(sz(6.)).rounded_full().bg(theme.success))
                        .child(t!("accounts.in_use"))
                        .into_any_element()
                } else {
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("accounts.click_to_switch"))
                        .into_any_element()
                };

                let state_switch_row = self.state.clone();
                let target_row = uid.clone();

                let mut row = h_flex()
                    .id(SharedString::from(format!("acct-row-{key}")))
                    .w_full()
                    .items_center()
                    .gap_3p5()
                    .px_4()
                    .py_3p5()
                    .when(idx > 0, |d| {
                        d.border_t_1().border_color(theme.border.opacity(0.7))
                    })
                    .when(!active, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(theme.secondary.opacity(0.45)))
                            .on_click(move |_, _, cx| {
                                state_switch_row
                                    .update(cx, |s, cx| s.switch_profile(id, &target_row, cx));
                            })
                    })
                    .child(
                        Avatar::new()
                            .name(nickname.clone())
                            .when_some(user.avatar_url.clone(), |a, url| a.src(thumb(&url, 40.))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_sm()
                                            .font_medium()
                                            .child(nickname.clone()),
                                    )
                                    .when(duplicate_name, |d| {
                                        d.child(
                                            div()
                                                .truncate()
                                                .text_xs()
                                                .text_color(muted)
                                                .child(uid.clone()),
                                        )
                                    }),
                            )
                            .child(status_line),
                    );

                // Right-side primary/secondary action
                let mut actions = h_flex().flex_none().items_center().gap_1p5();
                if expired {
                    let state = self.state.clone();
                    actions = actions.child(
                        Button::new(SharedString::from(format!("relogin-{key}")))
                            .small()
                            .primary()
                            .label(t!("accounts.relogin"))
                            .on_click(move |_, window, cx| {
                                open_login_dialog(state.clone(), id, window, cx)
                            }),
                    );
                } else if !active {
                    let state = self.state.clone();
                    let target = uid.clone();
                    actions = actions.child(
                        Button::new(SharedString::from(format!("switch-{key}")))
                            .small()
                            .outline()
                            .label(t!("settings.switch_profile"))
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| s.switch_profile(id, &target, cx));
                            }),
                    );
                }

                if active && !expired && !restoring && mono_runtime::transfer::is_supported(id) {
                    let state = self.state.clone();
                    actions = actions.child(
                        Button::new(SharedString::from(format!("transfer-{key}")))
                            .small()
                            .outline()
                            .icon(lucide("smartphone"))
                            .label(t!("accounts.transfer"))
                            .on_click(move |_, window, cx| {
                                open_transfer_dialog(state.clone(), id, window, cx)
                            }),
                    );
                }

                // Overflow menu for secondary / destructive actions
                let state_menu = self.state.clone();
                let uid_menu = uid.clone();
                let confirm_menu = confirm_name.clone();
                actions = actions.child(
                    Button::new(SharedString::from(format!("more-{key}")))
                        .small()
                        .ghost()
                        .icon(lucide("ellipsis"))
                        .tooltip(t!("player.more"))
                        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, _| {
                            if !active {
                                let state = state_menu.clone();
                                let uid = uid_menu.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(t!("accounts.menu_switch")).on_click(
                                        move |_, _, cx| {
                                            state.update(cx, |s, cx| s.switch_profile(id, &uid, cx))
                                        },
                                    ),
                                );
                            }
                            if expired {
                                let state = state_menu.clone();
                                menu =
                                    menu.item(PopupMenuItem::new(t!("accounts.relogin")).on_click(
                                        move |_, window, cx| {
                                            open_login_dialog(state.clone(), id, window, cx)
                                        },
                                    ));
                            }
                            let state = state_menu.clone();
                            let uid = uid_menu.clone();
                            let name = confirm_menu.clone();
                            menu.item(
                                PopupMenuItem::new(t!("accounts.menu_remove"))
                                    .icon(lucide("log-out"))
                                    .on_click(move |_, window, cx| {
                                        let (state, uid, name) =
                                            (state.clone(), uid.clone(), name.clone());
                                        window.open_alert_dialog(cx, move |alert, _, _| {
                                            let (state, uid) = (state.clone(), uid.clone());
                                            alert
                                                .title(
                                                    t!(
                                                        "settings.remove_confirm",
                                                        provider = id.name(),
                                                        user = name.clone()
                                                    )
                                                    .into_owned(),
                                                )
                                                .description(t!("settings.logout_desc"))
                                                .confirm()
                                                .ok_text(t!("settings.remove_profile"))
                                                .ok_variant(ButtonVariant::Danger)
                                                .on_ok(move |_, _, cx| {
                                                    state.update(cx, |s, cx| {
                                                        s.remove_profile(id, &uid, cx)
                                                    });
                                                    true
                                                })
                                        });
                                    }),
                            )
                        }),
                );

                row = row.child(actions);
                list_card = list_card.child(row);
            }

            let state_add = self.state.clone();
            let add_row = h_flex()
                .id(SharedString::from(format!("add-another-{}", id.key())))
                .w_full()
                .items_center()
                .justify_center()
                .gap_2()
                .py_2p5()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.3))
                .hover(|d| d.bg(theme.secondary.opacity(0.75)))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    open_login_dialog(state_add.clone(), id, window, cx);
                })
                .child(lucide("plus").small().text_color(muted))
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .text_color(theme.foreground.opacity(0.85))
                        .child(t!("accounts.add_another")),
                );

            v_flex()
                .w_full()
                .gap_3()
                .child(list_card)
                .child(add_row)
                .child(
                    div()
                        .pt_1()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("accounts.multi_hint")),
                )
                .into_any_element()
        };

        div()
            .id("accounts-detail-scroll")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .bg(theme.background)
            .child(
                v_flex()
                    .w_full()
                    .max_w(sz(520.))
                    .mx_auto()
                    .px_7()
                    .py_7()
                    .gap_6()
                    .child(hero)
                    .child(content),
            )
            .into_any_element()
    }
}

impl Focusable for AccountsWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AccountsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);
        super::widgets::set_device_scale(window.scale_factor());

        let providers = online_providers(self.state.read(cx));
        if !providers.contains(&self.selected)
            && let Some(&first) = providers.first()
        {
            self.selected = first;
        }
        let selected = self.selected;

        let theme = cx.theme();
        let title_bar = TitleBar::new()
            .h(sz(44.))
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex().gap_2().items_center().child(mono_logo(24.)).child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t!("accounts.title")),
                ),
            );

        v_flex()
            .image_cache(self.image_cache.clone())
            .id("mono-accounts-window")
            .key_context("AccountsWindow")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CloseAccounts, window, _| {
                window.remove_window();
            }))
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.smooth_scroll.interceptor())
            .child(title_bar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.render_rail(&providers, cx))
                    .child(self.render_detail(selected, cx)),
            )
    }
}
