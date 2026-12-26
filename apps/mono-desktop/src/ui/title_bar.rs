use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, TitleBar, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;

use super::MonoApp;
use super::widgets::{lucide, mono_logo, sz, thumb};
use crate::ui::sidebar::sidebar_width;
use crate::updater::UpdateStatus;

pub fn title_bar_height() -> Pixels {
    sz(60.)
}

/// The whole title bar is a window-drag area. On Windows the drag area wins
/// the hit test even over child elements, so a press on a control would start
/// a window move and its click would be lost. `occlude()` stops the hit test at
/// the control, so it gets normal client clicks.
fn control(child: impl IntoElement) -> Div {
    div().occlude().child(child)
}

pub(super) fn immersive_title_bar(
    window: &Window,
    cx: &App,
    collapse: impl IntoElement,
) -> impl IntoElement {
    let is_fullscreen = window.is_fullscreen();
    let fs_icon = if is_fullscreen {
        lucide("minimize-2")
    } else {
        lucide("maximize-2")
    };
    let fs_tip = if is_fullscreen {
        t!("title_bar.exit_fullscreen").into_owned()
    } else {
        t!("title_bar.fullscreen").into_owned()
    };
    let fullscreen_btn = h_flex()
        .id("immersive-fullscreen")
        .w(sz(32.))
        .h(sz(32.))
        .flex_none()
        .rounded(cx.theme().radius)
        .justify_center()
        .items_center()
        .cursor_pointer()
        .text_color(white().opacity(0.75))
        .hover(|d| d.bg(white().opacity(0.12)).text_color(white()))
        .active(|d| d.bg(white().opacity(0.2)).text_color(white()))
        .tooltip(move |window, cx| Tooltip::new(fs_tip.clone()).build(window, cx))
        .on_click(|_, window, _| window.toggle_fullscreen())
        .child(Icon::new(fs_icon).small());
    #[cfg(target_os = "windows")]
    {
        // Keep the native caption hit targets while drawing the glyphs over artwork.
        let caption = |id, area, icon| {
            let (hover, active) = if area == WindowControlArea::Close {
                (cx.theme().danger, cx.theme().danger_active)
            } else {
                (white().opacity(0.12), white().opacity(0.2))
            };
            h_flex()
                .id(id)
                .w(gpui_kit::component::TITLE_BAR_HEIGHT)
                .h_full()
                .flex_none()
                .justify_center()
                .items_center()
                .text_color(white().opacity(0.75))
                .hover(|d| d.bg(hover).text_color(white()))
                .active(|d| d.bg(active).text_color(white()))
                .window_control_area(area)
                .child(Icon::new(icon).small())
        };
        let supported = window.window_controls();
        h_flex()
            .h(title_bar_height())
            .child(
                h_flex()
                    .h_full()
                    .flex_1()
                    .gap_1()
                    .pl(px(12.))
                    .items_center()
                    .when(!is_fullscreen, |d| {
                        d.window_control_area(WindowControlArea::Drag)
                    })
                    .child(control(collapse))
                    .child(control(fullscreen_btn)),
            )
            .when(!is_fullscreen && supported.minimize, |d| {
                d.child(caption(
                    "immersive-minimize",
                    WindowControlArea::Min,
                    IconName::WindowMinimize,
                ))
            })
            .when(!is_fullscreen && supported.maximize, |d| {
                d.child(caption(
                    "immersive-maximize",
                    WindowControlArea::Max,
                    if window.is_maximized() {
                        IconName::WindowRestore
                    } else {
                        IconName::WindowMaximize
                    },
                ))
            })
            .when(!is_fullscreen, |d| {
                d.child(caption(
                    "immersive-close",
                    WindowControlArea::Close,
                    IconName::WindowClose,
                ))
            })
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = cx;
        let controls = h_flex()
            .gap_1()
            .items_center()
            .child(control(collapse))
            .child(control(fullscreen_btn));
        if is_fullscreen {
            div()
                .flex_shrink_0()
                .child(
                    h_flex()
                        .id("immersive-title-bar")
                        .h(title_bar_height())
                        .w_full()
                        .px(px(12.))
                        .items_center()
                        .bg(transparent_black())
                        .text_color(white())
                        .child(controls),
                )
                .into_any_element()
        } else {
            TitleBar::new()
                .h(title_bar_height())
                .bg(transparent_black())
                .border_b_0()
                .text_color(white())
                .child(controls)
                .into_any_element()
        }
    }
}

impl MonoApp {
    pub(super) fn render_title_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_fullscreen = window.is_fullscreen();
        let state = self.state.clone();
        let s = self.state.read(cx);
        let primary = s.primary();
        let user = s.primary_user().cloned();
        let restoring = s.account(primary).is_some_and(|a| a.restoring);
        let can_back = s.can_go_back();
        let update_status = s.update.status.clone();
        let in_settings = self.is_settings_open();
        let in_accounts = self.is_accounts_open();
        let theme = cx.theme();
        let bg = self.surface(theme.sidebar);

        let brand = h_flex()
            .w(sidebar_width() - sz(12.))
            .flex_none()
            .gap_2()
            .items_center()
            .child(mono_logo(42.))
            .child(div().text_xl().font_weight(FontWeight::BOLD).child("Mono"))
            .child(control(
                div()
                    .id("brand-preview")
                    .flex_none()
                    .mt(sz(1.))
                    .px(sz(6.))
                    .py(sz(2.5))
                    .rounded_full()
                    .border_1()
                    .border_color(theme.foreground.opacity(0.12))
                    .bg(theme.foreground.opacity(0.05))
                    .text_size(sz(11.))
                    .line_height(sz(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .tooltip(|window, cx| {
                        Tooltip::new(t!("title_bar.preview_tooltip").to_string()).build(window, cx)
                    })
                    .child(t!("title_bar.preview").into_owned()),
            ));

        let center = h_flex()
            .flex_1()
            .gap_3()
            .items_center()
            .child(control(
                Button::new("back")
                    .icon(IconName::ChevronLeft)
                    .outline()
                    .disabled(!can_back)
                    .tooltip(t!("title_bar.back"))
                    .on_click({
                        let state = state.clone();
                        move |_, _, cx| state.update(cx, |s, cx| s.go_back(cx))
                    }),
            ))
            .child({
                // Measured so the suggestion dropdown can sit under it.
                let cell = self.search_box.bounds.clone();
                control(
                    Input::new(&self.search)
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search)),
                )
                .relative()
                .w(sz(340.))
                .child(
                    canvas(move |b, _, _| cell.set(Some(b)), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
            });

        let actions = h_flex()
            .gap_1()
            .items_center()
            .pr_2()
            .map(|this| match &user {
                Some(u) => {
                    let name = u.nickname.clone();
                    let avatar = u.avatar_url.clone();
                    this.child(control(
                        h_flex()
                            .id("user")
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded(theme.radius)
                            .cursor_pointer()
                            .when(in_accounts, |s| s.bg(theme.secondary_hover))
                            .hover(|s| s.bg(theme.secondary_hover))
                            .items_center()
                            .tooltip(|window, cx| {
                                Tooltip::new(t!("accounts.title").to_string()).build(window, cx)
                            })
                            .child(
                                Avatar::new()
                                    .small()
                                    .name(name.clone())
                                    .when_some(avatar, |a, url| a.src(thumb(&url, 32.))),
                            )
                            .child(div().text_sm().child(name))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_accounts_window(cx);
                            })),
                    ))
                }
                None => this.child(control(
                    Button::new("login")
                        .icon(IconName::CircleUser)
                        .label(if restoring {
                            t!("title_bar.restoring").to_string()
                        } else {
                            t!("accounts.title").into_owned()
                        })
                        .ghost()
                        .selected(in_accounts)
                        .loading(restoring)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_accounts_window(cx);
                        })),
                )),
            })
            .when_some(
                match &update_status {
                    UpdateStatus::Available { version, .. }
                    | UpdateStatus::ManualAvailable { version, .. } => Some((
                        t!("updater.badge_available").into_owned(),
                        t!("updater.badge_available_tip", version = version).into_owned(),
                        false,
                        false,
                    )),
                    UpdateStatus::Downloading { progress, .. } => Some((
                        t!("updater.badge_downloading", progress = progress).into_owned(),
                        t!("updater.downloading_short").into_owned(),
                        false,
                        true,
                    )),
                    UpdateStatus::ReadyToRestart { version, .. } => Some((
                        t!("updater.badge_restart").into_owned(),
                        t!("updater.badge_restart_tip", version = version).into_owned(),
                        true,
                        false,
                    )),
                    _ => None,
                },
                |this, (label, tooltip, restart_now, loading)| {
                    let state = state.clone();
                    this.child(control(
                        Button::new("update-badge")
                            .icon(lucide("download"))
                            .label(label)
                            .small()
                            .loading(loading)
                            .when(restart_now, |b| b.primary())
                            .when(!restart_now, |b| b.outline())
                            .tooltip(tooltip)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if restart_now {
                                    state.update(cx, |s, cx| {
                                        s.apply_update_and_restart(cx);
                                    });
                                } else {
                                    this.open_settings_window(cx);
                                }
                            })),
                    ))
                },
            )
            .child(control(
                Button::new("fullscreen")
                    .icon(if is_fullscreen {
                        lucide("minimize-2")
                    } else {
                        lucide("maximize-2")
                    })
                    .ghost()
                    .tooltip(if is_fullscreen {
                        t!("title_bar.exit_fullscreen")
                    } else {
                        t!("title_bar.fullscreen")
                    })
                    .on_click(|_, window, _| {
                        window.toggle_fullscreen();
                    }),
            ))
            .child(control(
                Button::new("plugins")
                    .icon(lucide("puzzle"))
                    .ghost()
                    .selected(self.is_plugins_open())
                    .tooltip(t!("plugins.title"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_plugins_window(cx);
                    })),
            ))
            .child(control(
                Button::new("settings")
                    .icon(IconName::Settings)
                    .ghost()
                    .selected(in_settings)
                    .tooltip(t!("title_bar.settings"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_settings_window(cx);
                    })),
            ));

        if is_fullscreen {
            // Omit `TitleBar` in fullscreen because `gpui-kit` always draws
            // WindowControls (minimize/maximize/close) on Windows and Linux.
            div()
                .flex_shrink_0()
                .child(
                    h_flex()
                        .id("title-bar")
                        .h(title_bar_height())
                        .w_full()
                        .pl(px(12.))
                        .pr_1()
                        .items_center()
                        .justify_between()
                        .bg(bg)
                        .child(brand)
                        .child(center)
                        .child(actions),
                )
                .into_any_element()
        } else {
            TitleBar::new()
                .h(title_bar_height())
                .bg(bg)
                .border_b_0()
                .child(brand)
                .child(center)
                .child(actions)
                .into_any_element()
        }
    }
}
