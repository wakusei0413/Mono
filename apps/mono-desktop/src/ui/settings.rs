//! Standalone settings window and music-source (account + local folder) management.

use std::rc::Rc;

use super::selection::AnimatedButtonExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Selectable as _, Sizable as _, StyledExt as _, TitleBar,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_audio::{EQ_PRESETS, OutputMode};
use mono_core::{ProviderId, Quality, ReplayGainMode};
use rust_i18n::t;

use crate::i18n::Language;
use crate::state::{AppEvent, AppState};
use crate::theme::AppearanceMode;
use crate::updater::{UpdateChannel, UpdateStatus};

use super::widgets::{lucide, mono_logo, sz};
use super::{CloseSettings, MonoApp};

const SCALES: [(f32, &str); 5] = [
    (0.9, "90%"),
    (1.0, "100%"),
    (1.125, "112%"),
    (1.25, "125%"),
    (1.375, "137%"),
];

fn section(title: &str, hint: Option<&str>, cx: &App) -> Div {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .mt_8()
        .mb_3()
        .child(div().font_bold().text_lg().child(title.to_string()))
        .when_some(hint, |d, h| {
            d.child(
                div()
                    .w_full()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(h.to_string()),
            )
        })
}

fn card(cx: &App) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .px_5()
        .py_4()
        .gap_4()
        .items_center()
        .rounded(cx.theme().radius_lg)
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background)
}

fn settings_row(label: &str, hint: &str, control: AnyElement, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    card(cx)
        .flex_wrap()
        .justify_between()
        .gap_x_4()
        .gap_y_3()
        .child(
            v_flex()
                .flex_1()
                .min_w(sz(200.))
                .gap_1()
                .child(div().font_semibold().child(label.to_string()))
                .child(
                    div()
                        .w_full()
                        .text_sm()
                        .text_color(muted)
                        .child(hint.to_string()),
                ),
        )
        .child(div().flex_none().max_w_full().child(control))
}

fn badge(id: ProviderId) -> impl IntoElement {
    let icon = super::widgets::provider_icon(id);
    div()
        .size(sz(44.))
        .flex_none()
        .rounded(sz(12.))
        .bg(rgb(id.color()))
        .flex()
        .items_center()
        .justify_center()
        .text_color(white())
        .child(icon.size(sz(24.)))
}

fn open_autoeq_import_dialog(state: Entity<AppState>, window: &mut Window, cx: &mut App) {
    let input = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(8)
            .placeholder(t!("settings.eq_autoeq_placeholder"))
    });
    input.update(cx, |st, cx| st.focus(window, cx));
    let input_ok = input.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let state = state.clone();
        let input_ok = input_ok.clone();
        let muted = cx.theme().muted_foreground;
        dialog
            .title(t!("settings.eq_autoeq_title"))
            .w(sz(520.))
            .child(
                v_flex()
                    .gap_3()
                    .pt_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(t!("settings.eq_autoeq_hint")),
                    )
                    .child(div().h(sz(210.)).child(Textarea::new(&input).h_full()))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("autoeq-cancel")
                                    .label(t!("common.cancel"))
                                    .outline()
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("autoeq-import-ok")
                                    .label(t!("settings.eq_autoeq_apply"))
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        let text = input_ok.read(cx).value().to_string();
                                        let res =
                                            state.update(cx, |s, cx| s.import_autoeq(&text, cx));
                                        match res {
                                            Ok(()) => window.close_dialog(cx),
                                            Err(err) => {
                                                window.push_notification(
                                                    Notification::error(
                                                        t!(
                                                            "settings.eq_autoeq_failed",
                                                            error = err
                                                        )
                                                        .into_owned(),
                                                    ),
                                                    cx,
                                                );
                                            }
                                        }
                                    }),
                            ),
                    ),
            )
    });
}

fn format_eq_freq(hz: f32) -> String {
    if hz >= 1000.0 {
        let khz = hz / 1000.0;
        if (khz - khz.round()).abs() < 0.05 {
            format!("{}k", khz.round() as u32)
        } else {
            format!("{khz:.1}k")
        }
    } else {
        format!("{}", hz.round() as u32)
    }
}

fn pick_local_folders_for(state: Entity<AppState>, cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: true,
        prompt: Some(t!("settings.pick_folder_prompt").into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = rx.await {
            state.update(cx, |s, cx| s.add_local_folders(paths, cx));
        }
    })
    .detach();
}

impl MonoApp {
    /// Open the native OS directory picker to add local music folders.
    pub(super) fn pick_local_folders(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        pick_local_folders_for(self.state.clone(), cx);
    }

    pub(super) fn open_create_playlist(
        &mut self,
        provider: ProviderId,
        initial_track: Option<mono_core::Track>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let title = if provider == ProviderId::Local {
            t!("settings.new_local_playlist").into_owned()
        } else {
            t!("settings.new_provider_playlist", provider = provider.name()).into_owned()
        };
        let placeholder = if initial_track.is_some() {
            t!("settings.playlist_name_placeholder_add")
        } else {
            t!("settings.playlist_name_placeholder")
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        input.update(cx, |st, cx| st.focus(window, cx));
        let sub_state = state.clone();
        let sub_track = initial_track.clone();
        let enter_sub = cx.subscribe_in(
            &input,
            window,
            move |_, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = input.read(cx).value().to_string();
                    let track = sub_track.clone();
                    let ok =
                        sub_state.update(cx, |s, cx| s.create_playlist(provider, name, track, cx));
                    if ok {
                        window.close_dialog(cx);
                    }
                }
            },
        );
        enter_sub.detach();
        let input_ok = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let input_ok = input_ok.clone();
            let track = initial_track.clone();
            dialog.title(title.clone()).w(sz(400.)).child(
                v_flex().gap_4().pt_2().child(Input::new(&input)).child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("create-pl-cancel")
                                .label(t!("common.cancel"))
                                .outline()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("create-pl-ok")
                                .label(if track.is_some() {
                                    t!("common.create_and_add")
                                } else {
                                    t!("common.create")
                                })
                                .primary()
                                .on_click(move |_, window, cx| {
                                    let name = input_ok.read(cx).value().to_string();
                                    let track = track.clone();
                                    let ok = state.update(cx, |s, cx| {
                                        s.create_playlist(provider, name, track, cx)
                                    });
                                    if ok {
                                        window.close_dialog(cx);
                                    }
                                }),
                        ),
                ),
            )
        });
    }

    pub(super) fn open_rename_local_playlist(
        &mut self,
        id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let input = cx.new(|cx| {
            let mut st =
                InputState::new(window, cx).placeholder(t!("settings.new_name_placeholder"));
            st.set_value(current_name, window, cx);
            st
        });
        let input_ok = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let input_ok = input_ok.clone();
            let id = id.clone();
            dialog
                .title(t!("settings.rename_local_playlist"))
                .w(sz(380.))
                .child(
                    v_flex().gap_4().pt_2().child(Input::new(&input)).child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("rename-pl-cancel")
                                    .label(t!("common.cancel"))
                                    .outline()
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("rename-pl-ok")
                                    .label(t!("common.save"))
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        let name = input_ok.read(cx).value().to_string();
                                        let id = id.clone();
                                        let ok = state.update(cx, |s, cx| {
                                            s.rename_local_playlist(id, name, cx).is_ok()
                                        });
                                        if ok {
                                            window.close_dialog(cx);
                                        }
                                    }),
                            ),
                    ),
                )
        });
    }

    pub(super) fn open_create_hybrid_playlist(
        &mut self,
        initial_track: Option<mono_core::Track>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let placeholder = if initial_track.is_some() {
            t!("settings.playlist_name_placeholder_add")
        } else {
            t!("settings.playlist_name_placeholder")
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        input.update(cx, |st, cx| st.focus(window, cx));
        let sub_state = state.clone();
        let sub_track = initial_track.clone();
        let enter_sub = cx.subscribe_in(
            &input,
            window,
            move |_, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = input.read(cx).value().to_string();
                    let track = sub_track.clone();
                    let ok =
                        sub_state.update(cx, |s, cx| s.create_hybrid_playlist(name, track, cx));
                    if ok {
                        window.close_dialog(cx);
                    }
                }
            },
        );
        enter_sub.detach();
        let input_ok = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let input_ok = input_ok.clone();
            let track = initial_track.clone();
            dialog
                .title(t!("settings.new_hybrid_playlist"))
                .w(sz(400.))
                .child(
                    v_flex().gap_4().pt_2().child(Input::new(&input)).child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("create-hybrid-cancel")
                                    .label(t!("common.cancel"))
                                    .outline()
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("create-hybrid-ok")
                                    .label(if track.is_some() {
                                        t!("common.create_and_add")
                                    } else {
                                        t!("common.create")
                                    })
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        let name = input_ok.read(cx).value().to_string();
                                        let track = track.clone();
                                        let ok = state.update(cx, |s, cx| {
                                            s.create_hybrid_playlist(name, track, cx)
                                        });
                                        if ok {
                                            window.close_dialog(cx);
                                        }
                                    }),
                            ),
                    ),
                )
        });
    }

    pub(super) fn open_rename_hybrid_playlist(
        &mut self,
        id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let input = cx.new(|cx| {
            let mut st =
                InputState::new(window, cx).placeholder(t!("settings.new_name_placeholder"));
            st.set_value(current_name, window, cx);
            st
        });
        let input_ok = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let input_ok = input_ok.clone();
            let id = id.clone();
            dialog
                .title(t!("settings.rename_hybrid_playlist"))
                .w(sz(380.))
                .child(
                    v_flex().gap_4().pt_2().child(Input::new(&input)).child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("rename-hybrid-cancel")
                                    .label(t!("common.cancel"))
                                    .outline()
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("rename-hybrid-ok")
                                    .label(t!("common.save"))
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        let name = input_ok.read(cx).value().to_string();
                                        let id = id.clone();
                                        if !name.trim().is_empty() {
                                            state.update(cx, |s, cx| {
                                                s.rename_hybrid_playlist(id, name, cx)
                                            });
                                            window.close_dialog(cx);
                                        }
                                    }),
                            ),
                    ),
                )
        });
    }
}

/// Standalone settings window sharing `AppState` and `LruImageCache` with the main window.
pub(super) struct SettingsWindow {
    state: Entity<AppState>,
    image_cache: Entity<crate::image_cache::LruImageCache>,
    open_accounts: Rc<dyn Fn(&mut App)>,
    focus: FocusHandle,
    smooth_scroll: crate::smooth_scroll::SmoothScroll,
    _touch: Option<crate::touch::WindowsTouch>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsWindow {
    pub(super) fn new(
        state: Entity<AppState>,
        image_cache: Entity<crate::image_cache::LruImageCache>,
        open_accounts: Rc<dyn Fn(&mut App)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.set_window_title(&format!("{} - Mono", t!("settings.title")));
        // Close via GPUI's `remove_window()` instead of letting Win32 `DefWindowProcW`
        // destroy `HWND` before `WindowsWindow::drop` cleans up drag-drop & placement.
        window.on_window_should_close(cx, |window, _| {
            window.remove_window();
            false
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);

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
                        window.set_window_title(&format!("{} - Mono", t!("settings.title")));
                        cx.notify();
                    }
                    _ => {}
                },
            ),
        ];

        Self {
            state,
            image_cache,
            open_accounts,
            focus,
            smooth_scroll: Default::default(),
            _touch: crate::touch::WindowsTouch::install(window, cx),
            _subscriptions: subscriptions,
        }
    }

    #[inline(never)]
    fn render_appearance_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let mono = self.state.read(cx).settings.theme.clone();
        let muted = cx.theme().muted_foreground;

        let mode_row = h_flex().flex_wrap().gap_2().children(
            [AppearanceMode::Light, AppearanceMode::Dark]
                .into_iter()
                .map(|mode| {
                    let state = state.clone();
                    let selected = mono.mode == mode;
                    Button::new(SharedString::from(format!("theme-mode-{}", mode.key())))
                        .label(match mode {
                            AppearanceMode::Light => t!("settings.theme_mode_light"),
                            AppearanceMode::Dark => t!("settings.theme_mode_dark"),
                        })
                        .animated_selection(selected, cx)
                        .on_click(move |_, window, cx| {
                            state.update(cx, |s, cx| s.set_theme_mode(mode, Some(window), cx))
                        })
                }),
        );

        let motion_enabled = !mono.reduce_motion;
        let motion_toggle = {
            let state = state.clone();
            div()
                .id("motion-effects-toggle")
                .w(sz(48.))
                .h(sz(28.))
                .p(sz(3.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_start()
                .bg(if motion_enabled {
                    cx.theme().primary
                } else {
                    muted
                })
                .child(
                    div()
                        .size(sz(22.))
                        .rounded_full()
                        .bg(cx.theme().background)
                        .when(motion_enabled, |d| d.ml(sz(20.))),
                )
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| {
                        s.update_theme_field(true, |t| t.reduce_motion = !t.reduce_motion, cx)
                    });
                })
        };

        let advanced_fx_enabled = mono.advanced_visual_effects;
        let advanced_fx_toggle = {
            let state = state.clone();
            div()
                .id("advanced-visual-effects-toggle")
                .w(sz(48.))
                .h(sz(28.))
                .p(sz(3.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_start()
                .bg(if advanced_fx_enabled {
                    cx.theme().primary
                } else {
                    muted
                })
                .child(
                    div()
                        .size(sz(22.))
                        .rounded_full()
                        .bg(cx.theme().background)
                        .when(advanced_fx_enabled, |d| d.ml(sz(20.))),
                )
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| {
                        s.update_theme_field(
                            true,
                            |t| t.advanced_visual_effects = !t.advanced_visual_effects,
                            cx,
                        )
                    });
                })
        };

        v_flex()
            .w_full()
            .min_w_0()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .items_end()
                    .gap_x_4()
                    .gap_y_2()
                    .mt_8()
                    .mb_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(sz(200.))
                            .gap_1()
                            .child(div().font_bold().text_lg().child(t!("settings.theme")))
                            .child(
                                div()
                                    .w_full()
                                    .text_sm()
                                    .text_color(muted)
                                    .child(t!("settings.theme_hint")),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .gap_3()
                    .child(settings_row(
                        t!("settings.theme_mode").as_ref(),
                        t!("settings.theme_mode_hint").as_ref(),
                        mode_row.into_any_element(),
                        cx,
                    ))
                    .child(settings_row(
                        t!("settings.theme_motion").as_ref(),
                        t!("settings.theme_motion_hint").as_ref(),
                        motion_toggle.into_any_element(),
                        cx,
                    ))
                    .child(settings_row(
                        t!("settings.theme_advanced_fx").as_ref(),
                        t!("settings.theme_advanced_fx_hint").as_ref(),
                        advanced_fx_toggle.into_any_element(),
                        cx,
                    )),
            )
            .into_any_element()
    }
    #[inline(never)]
    fn render_about_and_updates(&self, cx: &App) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let update_channel = s.settings.update_channel;
        let auto_check_updates = s.settings.auto_check_updates;
        let auto_start = s.settings.auto_start;
        let auto_update = s.settings.auto_update;
        let update_installed = s.update.installed;
        let update_effective_channel = s.update.effective_channel(update_channel);
        let update_status = s.update.status.clone();
        let muted = cx.theme().muted_foreground;
        let data_dir = mono_core::storage::data_dir();
        let log_dir = crate::logging::log_dir();

        let update_channel_label = |ch: UpdateChannel| -> String {
            match ch {
                UpdateChannel::Stable => t!("updater.channel_stable").into_owned(),
                UpdateChannel::Nightly => t!("updater.channel_nightly").into_owned(),
            }
        };
        let update_channel_row =
            h_flex()
                .flex_wrap()
                .gap_2()
                .children(UpdateChannel::ALL.iter().map(|&ch| {
                    let state = state.clone();
                    let selected = update_channel == ch;
                    Button::new(SharedString::from(format!("upd-ch-{}", ch.key())))
                        .label(update_channel_label(ch))
                        .animated_selection(selected, cx)
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| s.set_update_channel(ch, cx))
                        })
                }));
        let auto_check_toggle = h_flex()
            .gap_2()
            .child({
                let state = state.clone();
                Button::new("auto-upd-on")
                    .label(t!("common.on"))
                    .animated_selection(auto_check_updates, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_auto_check_updates(true, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("auto-upd-off")
                    .label(t!("common.off"))
                    .animated_selection(!auto_check_updates, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_auto_check_updates(false, cx))
                    })
            });

        let auto_start_toggle = h_flex()
            .gap_2()
            .child({
                let state = state.clone();
                Button::new("auto-start-on")
                    .label(t!("common.on"))
                    .animated_selection(auto_start, cx)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_auto_start(true, cx)))
            })
            .child({
                let state = state.clone();
                Button::new("auto-start-off")
                    .label(t!("common.off"))
                    .animated_selection(!auto_start, cx)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_auto_start(false, cx)))
            });

        let auto_update_toggle = h_flex()
            .gap_2()
            .child({
                let state = state.clone();
                Button::new("auto-install-on")
                    .label(t!("common.on"))
                    .animated_selection(auto_update, cx)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_auto_update(true, cx)))
            })
            .child({
                let state = state.clone();
                Button::new("auto-install-off")
                    .label(t!("common.off"))
                    .animated_selection(!auto_update, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_auto_update(false, cx))
                    })
            });

        let (update_hint, update_notes): (String, Option<String>) = match &update_status {
            UpdateStatus::Idle => (
                if update_installed {
                    t!("updater.status_idle").into_owned()
                } else {
                    t!("updater.status_unpacked").into_owned()
                },
                None,
            ),
            UpdateStatus::Checking => (t!("updater.status_checking").into_owned(), None),
            UpdateStatus::UpToDate => (t!("updater.status_up_to_date").into_owned(), None),
            UpdateStatus::Available { version, notes, .. } => (
                t!("updater.status_available", version = version).into_owned(),
                (!notes.trim().is_empty()).then(|| notes.clone()),
            ),
            UpdateStatus::ManualAvailable { version, notes, .. } => (
                t!("updater.status_manual_available", version = version).into_owned(),
                (!notes.trim().is_empty()).then(|| notes.clone()),
            ),
            UpdateStatus::Downloading {
                version,
                progress,
                notes,
            } => (
                t!(
                    "updater.status_downloading",
                    version = version,
                    progress = progress
                )
                .into_owned(),
                (!notes.trim().is_empty()).then(|| notes.clone()),
            ),
            UpdateStatus::ReadyToRestart { version, notes, .. } => (
                t!("updater.status_ready", version = version).into_owned(),
                (!notes.trim().is_empty()).then(|| notes.clone()),
            ),
            UpdateStatus::Applying { version } => (
                t!("updater.status_applying", version = version).into_owned(),
                None,
            ),
            UpdateStatus::Error(err) => {
                (t!("updater.status_error", error = err).into_owned(), None)
            }
        };

        let update_actions: AnyElement = match &update_status {
            UpdateStatus::Idle | UpdateStatus::UpToDate | UpdateStatus::Error(_) => {
                let state = state.clone();
                Button::new("check-updates")
                    .icon(lucide("refresh-cw"))
                    .label(t!("updater.check_now"))
                    .outline()
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.check_for_updates(true, cx))
                    })
                    .into_any_element()
            }
            UpdateStatus::Checking => Button::new("check-updates-busy")
                .label(t!("updater.checking"))
                .outline()
                .loading(true)
                .disabled(true)
                .into_any_element(),
            UpdateStatus::Available { .. } => h_flex()
                .gap_2()
                .child({
                    let state = state.clone();
                    Button::new("download-update")
                        .icon(lucide("download"))
                        .label(t!("updater.download"))
                        .primary()
                        .on_click(move |_, _, cx| state.update(cx, |s, cx| s.download_update(cx)))
                })
                .child({
                    let state = state.clone();
                    Button::new("recheck-updates")
                        .icon(lucide("refresh-cw"))
                        .outline()
                        .tooltip(t!("updater.check_now"))
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| s.check_for_updates(true, cx))
                        })
                })
                .into_any_element(),
            UpdateStatus::ManualAvailable { release_url, .. } => {
                let url = release_url.clone();
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("open-release-url")
                            .icon(lucide("external-link"))
                            .label(t!("updater.open_release"))
                            .primary()
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    )
                    .child({
                        let state = state.clone();
                        Button::new("recheck-updates-manual")
                            .icon(lucide("refresh-cw"))
                            .outline()
                            .tooltip(t!("updater.check_now"))
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| s.check_for_updates(true, cx))
                            })
                    })
                    .into_any_element()
            }
            UpdateStatus::Downloading { progress, .. } => Button::new("downloading-update")
                .label(t!("updater.badge_downloading", progress = progress))
                .outline()
                .loading(true)
                .disabled(true)
                .into_any_element(),
            UpdateStatus::ReadyToRestart { .. } => {
                let state = state.clone();
                Button::new("restart-update")
                    .icon(lucide("refresh-cw"))
                    .label(t!("updater.restart_to_update"))
                    .primary()
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.apply_update_and_restart(cx))
                    })
                    .into_any_element()
            }
            UpdateStatus::Applying { .. } => Button::new("applying-update")
                .label(t!("updater.applying"))
                .primary()
                .loading(true)
                .disabled(true)
                .into_any_element(),
        };

        let update_notes_preview = update_notes.map(|raw| {
            let trimmed: String = raw
                .lines()
                .filter(|l| {
                    let t = l.trim();
                    !t.starts_with("<details")
                        && !t.starts_with("</details")
                        && !t.starts_with("<summary")
                        && !t.starts_with("</summary")
                        && !t.starts_with("**Compare**:")
                })
                .take(8)
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string();
            div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .px_3()
                .py_2p5()
                .rounded(cx.theme().radius)
                .bg(cx.theme().secondary)
                .text_xs()
                .text_color(muted)
                .child(trimmed)
        });

        let track_badge = match crate::updater::track_from_channel(&update_effective_channel) {
            "nightly" => Tag::secondary()
                .small()
                .child(t!("updater.channel_nightly").into_owned()),
            _ => Tag::secondary()
                .small()
                .child(t!("updater.channel_stable").into_owned()),
        };

        let about_update_card = v_flex()
            .w_full()
            .min_w_0()
            .px_5()
            .py_4()
            .gap_3()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap_x_4()
                    .gap_y_3()
                    .items_center()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(sz(200.))
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .font_semibold()
                                            .child(format!("Mono {}", crate::APP_VERSION)),
                                    )
                                    .child(track_badge),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_sm()
                                    .text_color(muted)
                                    .child(update_hint),
                            ),
                    )
                    .child(div().flex_none().max_w_full().child(update_actions)),
            )
            .when_some(update_notes_preview, |d, preview| d.child(preview));

        v_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .child(about_update_card)
            .child(settings_row(
                t!("updater.channel_title").as_ref(),
                &t!("updater.channel_hint", channel = update_effective_channel),
                update_channel_row.into_any_element(),
                cx,
            ))
            .child(settings_row(
                t!("updater.auto_check_title").as_ref(),
                t!("updater.auto_check_hint").as_ref(),
                auto_check_toggle.into_any_element(),
                cx,
            ))
            .child(settings_row(
                t!("updater.auto_start_title").as_ref(),
                t!("updater.auto_start_hint").as_ref(),
                auto_start_toggle.into_any_element(),
                cx,
            ))
            .child(settings_row(
                t!("updater.auto_update_title").as_ref(),
                t!("updater.auto_update_hint").as_ref(),
                auto_update_toggle.into_any_element(),
                cx,
            ))
            .child(settings_row(
                t!("settings.data_title").as_ref(),
                &t!("settings.data_dir", path = data_dir.display()),
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("open-data")
                            .label(t!("settings.open_data"))
                            .outline()
                            .on_click(move |_, _, cx| cx.open_with_system(&data_dir)),
                    )
                    .child(
                        Button::new("open-logs")
                            .label(t!("settings.open_logs"))
                            .outline()
                            .on_click(move |_, _, cx| cx.open_with_system(&log_dir)),
                    )
                    .into_any_element(),
                cx,
            ))
            .into_any_element()
    }

    #[inline(never)]
    fn render_peq_section(&self, cx: &App) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let eq = s.settings.eq.clone();
        let auto_dev = s.settings.auto_switch_device_eq;
        let active_dev = s.active_output_device();
        let saved_devices: Vec<String> = s.settings.device_eq_profiles.keys().cloned().collect();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let primary = theme.primary;
        let warning = theme.warning;

        let eq_toggle = h_flex()
            .gap_2()
            .child({
                let state = state.clone();
                Button::new("eq-on")
                    .label(t!("common.on"))
                    .animated_selection(eq.enabled, cx)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_eq_enabled(true, cx)))
            })
            .child({
                let state = state.clone();
                Button::new("eq-off")
                    .label(t!("settings.eq_bypass"))
                    .animated_selection(!eq.enabled, cx)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_eq_enabled(false, cx)))
            });

        let auto_dev_toggle = h_flex()
            .gap_2()
            .child({
                let state = state.clone();
                Button::new("eq-dev-auto-on")
                    .label(t!("common.on"))
                    .animated_selection(auto_dev, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_auto_switch_device_eq(true, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("eq-dev-auto-off")
                    .label(t!("common.off"))
                    .animated_selection(!auto_dev, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_auto_switch_device_eq(false, cx))
                    })
            });

        let device_hint = match &active_dev {
            Some(dev) => t!(
                "settings.eq_auto_device_hint_active",
                device = dev,
                count = saved_devices.len()
            )
            .into_owned(),
            None => t!("settings.eq_auto_device_hint").into_owned(),
        };

        // Preset row + Import AutoEQ + Reset
        let presets_row = h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .items_center()
            .children(EQ_PRESETS.iter().map(|preset| {
                let state = state.clone();
                let id = preset.id;
                let selected = eq.preset.as_deref() == Some(id);
                Button::new(SharedString::from(format!("eq-preset-{id}")))
                    .small()
                    .label(super::audio_controls::eq_preset_label(id))
                    .animated_selection(selected, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.apply_eq_preset(id, cx));
                    })
            }))
            .child({
                let state = state.clone();
                Button::new("eq-import-autoeq")
                    .small()
                    .outline()
                    .icon(lucide("file-text"))
                    .label(t!("settings.eq_import_autoeq"))
                    .on_click(move |_, window, cx| {
                        open_autoeq_import_dialog(state.clone(), window, cx);
                    })
            })
            .child({
                let state = state.clone();
                Button::new("eq-reset")
                    .small()
                    .outline()
                    .label(t!("settings.eq_reset"))
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.reset_eq(cx)))
            });

        // Preamp control
        let preamp = eq.preamp_db;
        let preamp_controls = h_flex()
            .gap_1p5()
            .items_center()
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t!("settings.eq_preamp")),
            )
            .child({
                let state = state.clone();
                Button::new("eq-preamp-m1")
                    .xsmall()
                    .outline()
                    .label("-1")
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_eq_preamp(preamp - 1.0, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("eq-preamp-m05")
                    .xsmall()
                    .outline()
                    .label("-0.5")
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_eq_preamp(preamp - 0.5, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("eq-preamp-val")
                    .xsmall()
                    .ghost()
                    .label(format!("{preamp:+.1} dB"))
                    .tooltip(t!("settings.eq_click_reset_zero"))
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_eq_preamp(0.0, cx)))
            })
            .child({
                let state = state.clone();
                Button::new("eq-preamp-p05")
                    .xsmall()
                    .outline()
                    .label("+0.5")
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_eq_preamp(preamp + 0.5, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("eq-preamp-p1")
                    .xsmall()
                    .outline()
                    .label("+1")
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_eq_preamp(preamp + 1.0, cx))
                    })
            });

        // Visual 10-band (or imported N-band) equalizer strip
        let half_h = 46.0_f32;
        let band_cols = h_flex()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap_1p5()
            .children(eq.bands.iter().enumerate().map(|(idx, band)| {
                let state_up = state.clone();
                let state_dn = state.clone();
                let state_zero = state.clone();
                let gain = band.gain_db;
                let frac = (gain.abs() / 12.0).clamp(0.0, 1.0);
                let bar_px = (frac * half_h).max(if gain.abs() > 0.05 { 2.0 } else { 0.0 });
                let pos_h = if gain > 0.0 { bar_px } else { 0.0 };
                let neg_h = if gain < 0.0 { bar_px } else { 0.0 };
                let bar_color = if !eq.enabled {
                    muted.opacity(0.45)
                } else if gain >= 0.0 {
                    primary
                } else {
                    warning
                };

                v_flex()
                    .w(sz(58.))
                    .items_center()
                    .gap_1()
                    .py_2()
                    .px_1()
                    .rounded(theme.radius)
                    .bg(theme.secondary.opacity(0.45))
                    .child(
                        Button::new(SharedString::from(format!("eq-b-up-{idx}")))
                            .xsmall()
                            .ghost()
                            .icon(lucide("plus"))
                            .on_click(move |_, _, cx| {
                                state_up.update(cx, |s, cx| s.set_eq_band_gain(idx, gain + 1.0, cx))
                            }),
                    )
                    // Vertical bipolar meter
                    .child(
                        v_flex()
                            .w(sz(10.))
                            .h(sz(half_h * 2.0 + 2.0))
                            .rounded_full()
                            .bg(theme.border.opacity(0.65))
                            .overflow_hidden()
                            .items_center()
                            .child(
                                div()
                                    .w_full()
                                    .h(sz(half_h))
                                    .flex()
                                    .items_end()
                                    .child(div().w_full().h(sz(pos_h)).bg(bar_color)),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(sz(2.))
                                    .bg(theme.muted_foreground.opacity(0.5)),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(sz(half_h))
                                    .flex()
                                    .items_start()
                                    .child(div().w_full().h(sz(neg_h)).bg(bar_color)),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("eq-b-dn-{idx}")))
                            .xsmall()
                            .ghost()
                            .icon(lucide("minus"))
                            .on_click(move |_, _, cx| {
                                state_dn.update(cx, |s, cx| s.set_eq_band_gain(idx, gain - 1.0, cx))
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("eq-b-val-{idx}")))
                            .text_size(sz(11.))
                            .font_semibold()
                            .text_color(if gain.abs() > 0.05 && eq.enabled {
                                theme.foreground
                            } else {
                                muted
                            })
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                state_zero.update(cx, |s, cx| s.set_eq_band_gain(idx, 0.0, cx))
                            })
                            .child(format!("{gain:+.1}")),
                    )
                    .child(
                        div()
                            .text_size(sz(11.))
                            .text_color(muted)
                            .child(format_eq_freq(band.freq_hz)),
                    )
                    .child(
                        div()
                            .text_size(sz(10.))
                            .text_color(muted.opacity(0.75))
                            .child(format!("Q{:.1}", band.q)),
                    )
            }));

        v_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .child(settings_row(
                t!("settings.eq_enable").as_ref(),
                t!("settings.eq_enable_hint").as_ref(),
                eq_toggle.into_any_element(),
                cx,
            ))
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .px_5()
                    .py_4()
                    .gap_3()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .gap_3()
                            .items_center()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(sz(200.))
                                    .gap_1()
                                    .child(
                                        div().font_semibold().child(t!("settings.eq_auto_device")),
                                    )
                                    .child(div().text_sm().text_color(muted).child(device_hint)),
                            )
                            .child(div().flex_none().child(auto_dev_toggle)),
                    )
                    .when(!saved_devices.is_empty(), |v| {
                        v.child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .gap_2()
                                .items_center()
                                .children(saved_devices.iter().enumerate().map(|(i, dev)| {
                                    let state = state.clone();
                                    let dev_del = dev.clone();
                                    let is_active = active_dev.as_deref() == Some(dev.as_str());
                                    h_flex()
                                        .gap_1()
                                        .pl_2p5()
                                        .pr_1()
                                        .py_1()
                                        .items_center()
                                        .rounded(theme.radius)
                                        .border_1()
                                        .border_color(if is_active {
                                            primary.opacity(0.6)
                                        } else {
                                            theme.border
                                        })
                                        .bg(theme.secondary)
                                        .child(
                                            div()
                                                .text_xs()
                                                .max_w(sz(220.))
                                                .truncate()
                                                .child(dev.clone()),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "eq-rm-dev-{i}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .icon(lucide("x"))
                                            .on_click(move |_, _, cx| {
                                                let d = dev_del.clone();
                                                state.update(cx, |s, cx| {
                                                    s.delete_device_eq_profile(&d, cx)
                                                });
                                            }),
                                        )
                                })),
                        )
                    }),
            )
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .px_5()
                    .py_4()
                    .gap_4()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .gap_3()
                            .items_center()
                            .child(div().font_semibold().child(t!("settings.eq_bands_title")))
                            .child(preamp_controls),
                    )
                    .child(presets_row)
                    .child(band_cols),
            )
            .into_any_element()
    }

    fn render_sources_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let id = ProviderId::Local;
        let local_folders = s.local_folders.clone();
        let local_count = s.local_track_count;
        let local_scanning = s.local_scanning;
        let local_enriching = s.local_enriching;
        let muted = cx.theme().muted_foreground;
        let online_providers: Vec<ProviderId> = s
            .available_providers()
            .into_iter()
            .filter(|&pid| s.provider_caps(pid).requires_login)
            .collect();
        let connected_platforms = online_providers
            .iter()
            .filter(|&&pid| {
                s.account(pid)
                    .is_some_and(|a| a.user.is_some() && !a.expired)
            })
            .count();
        let accounts_summary = t!(
            "accounts.connected_summary",
            connected = connected_platforms,
            total = online_providers.len()
        )
        .into_owned();
        let open_accounts = self.open_accounts.clone();

        let mut sources = v_flex().gap_3().child(
            card(cx)
                .justify_between()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_4()
                        .items_center()
                        .child(
                            div()
                                .size(sz(44.))
                                .flex_none()
                                .rounded(sz(12.))
                                .bg(cx.theme().secondary)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(cx.theme().foreground)
                                .child(lucide("users").size(sz(20.))),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(div().font_semibold().child(t!("accounts.title")))
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted)
                                        .truncate()
                                        .child(accounts_summary),
                                ),
                        ),
                )
                .child(
                    Button::new("open-accounts-window")
                        .outline()
                        .label(t!("accounts.manage_btn"))
                        .on_click(move |_, _, cx| (open_accounts)(cx)),
                ),
        );
        let status_text = if local_scanning {
            t!("settings.scanning_folders").into_owned()
        } else if local_enriching {
            t!("settings.local_scanning", count = local_count).into_owned()
        } else if local_folders.is_empty() {
            t!("settings.no_folders").into_owned()
        } else {
            t!(
                "settings.folder_summary",
                folders = local_folders.len(),
                songs = local_count
            )
            .into_owned()
        };

        let folder_rows = v_flex().gap_2().children(local_folders.iter().map(|path| {
            let p_remove = path.clone();
            let state = state.clone();
            let label = path.display().to_string();
            h_flex()
                .w_full()
                .px_3()
                .py_2()
                .gap_3()
                .items_center()
                .rounded(cx.theme().radius)
                .bg(cx.theme().secondary)
                .child(lucide("folder").small().text_color(muted))
                .child(div().flex_1().min_w_0().text_sm().truncate().child(label))
                .child(
                    Button::new(SharedString::from(format!("rm-dir-{}", path.display())))
                        .icon(lucide("trash"))
                        .ghost()
                        .xsmall()
                        .tooltip(t!("settings.remove_folder"))
                        .on_click(move |_, _, cx| {
                            let p = p_remove.clone();
                            state.update(cx, |s, cx| s.remove_local_folder(p, cx));
                        }),
                )
        }));

        let state_scan = state.clone();
        sources = sources.child(
            v_flex()
                .w_full()
                .px_5()
                .py_4()
                .gap_4()
                .rounded(cx.theme().radius_lg)
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().background)
                .child(
                    h_flex()
                        .w_full()
                        .gap_4()
                        .items_center()
                        .child(badge(id))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(div().font_semibold().child(id.name()))
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted)
                                        .truncate()
                                        .child(status_text),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Button::new("local-rescan")
                                        .icon(lucide("refresh-cw"))
                                        .label(t!("tracks.rescan"))
                                        .outline()
                                        .disabled(local_scanning || local_folders.is_empty())
                                        .on_click(move |_, _, cx| {
                                            state_scan.update(cx, |s, cx| s.rescan_local(cx));
                                        }),
                                )
                                .child(
                                    Button::new("local-add-folder")
                                        .icon(lucide("folder-plus"))
                                        .label(t!("tracks.add_folder"))
                                        .primary()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            pick_local_folders_for(this.state.clone(), cx)
                                        })),
                                ),
                        ),
                )
                .when(!local_folders.is_empty(), |d| d.child(folder_rows))
                .when(local_folders.is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(t!("settings.local_formats")),
                    )
                }),
        );
        sources.into_any_element()
    }

    fn render_playback_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let quality = s.settings.quality;
        let output_device = s.settings.output_device.clone();
        let asio_device = s.settings.asio_device.clone();
        let active_output_device = s.active_output_device();
        let output_mode = s.settings.output_mode;
        let crossfade_ms = s.settings.crossfade_ms;
        let rg_mode = s.settings.replay_gain_mode;
        let prefer_local_lossless = s.settings.prefer_local_lossless;
        let signal_path = s.status.signal_path.clone();
        let audio_cache_mb = s.settings.audio_cache_mb;
        let cache_stats = s.audio_cache_stats();
        let row =
            |label: &str, hint: &str, control: AnyElement| settings_row(label, hint, control, cx);
        // ---- Playback
        let is_asio_mode = output_mode == OutputMode::Asio;
        let asio_drivers = if is_asio_mode {
            mono_audio::list_asio_devices()
        } else {
            Vec::new()
        };
        let output_device_title = if is_asio_mode {
            t!("settings.asio_driver")
        } else {
            t!("settings.output_device")
        };
        let output_device_hint = if is_asio_mode {
            if signal_path.output_mode == OutputMode::Asio {
                let dev = active_output_device
                    .as_deref()
                    .or(asio_device.as_deref())
                    .unwrap_or("ASIO");
                t!("settings.asio_device_active_hint", device = dev).into_owned()
            } else if asio_drivers.is_empty() {
                t!("settings.asio_no_drivers_hint").into_owned()
            } else {
                t!("settings.asio_device_hint").into_owned()
            }
        } else {
            match (&output_device, &active_output_device) {
                (None, Some(active)) => {
                    t!("settings.output_device_follow_hint", device = active).into_owned()
                }
                (None, None) => t!("settings.output_device_follow_empty_hint").into_owned(),
                (Some(selected), Some(active)) if selected != active => {
                    t!("settings.output_device_fallback_hint", device = active).into_owned()
                }
                (Some(_), _) => t!("settings.output_device_pinned_hint").into_owned(),
            }
        };
        let output_device_control: AnyElement = if is_asio_mode {
            let state_pick = state.clone();
            let state_panel = state.clone();
            let current_asio = asio_device.clone();
            let asio_label = asio_device.clone().unwrap_or_else(|| {
                if asio_drivers.is_empty() {
                    t!("settings.asio_no_drivers").into_owned()
                } else {
                    t!("settings.asio_device_auto").into_owned()
                }
            });
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Button::new("asio-device-picker")
                        .outline()
                        .icon(lucide("volume-2"))
                        .label(asio_label)
                        .max_w(sz(260.))
                        .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                            let drivers = mono_audio::list_asio_devices();
                            let state_auto = state_pick.clone();
                            let mut menu = menu.item(
                                PopupMenuItem::new(t!("settings.asio_device_auto"))
                                    .checked(current_asio.is_none())
                                    .on_click(move |_, _, cx| {
                                        state_auto.update(cx, |s, cx| s.set_asio_device(None, cx))
                                    }),
                            );
                            menu = menu.separator();
                            if drivers.is_empty() {
                                menu = menu.item(
                                    PopupMenuItem::new(t!("settings.asio_no_drivers"))
                                        .disabled(true),
                                );
                            } else {
                                for drv in drivers {
                                    let st = state_pick.clone();
                                    let name = drv.name.clone();
                                    let checked = current_asio.as_deref() == Some(name.as_str());
                                    menu = menu.item(
                                        PopupMenuItem::new(drv.name).checked(checked).on_click(
                                            move |_, _, cx| {
                                                let name = name.clone();
                                                st.update(cx, |s, cx| {
                                                    s.set_asio_device(Some(name), cx)
                                                })
                                            },
                                        ),
                                    );
                                }
                            }
                            menu
                        }),
                )
                .when(signal_path.output_mode == OutputMode::Asio, |h| {
                    h.child(
                        Button::new("asio-control-panel")
                            .outline()
                            .icon(lucide("sliders-horizontal"))
                            .label(t!("settings.asio_control_panel"))
                            .on_click(move |_, _, cx| {
                                state_panel.read(cx).open_asio_control_panel();
                            }),
                    )
                })
                .into_any_element()
        } else {
            let output_device_label = output_device
                .clone()
                .unwrap_or_else(|| t!("settings.output_device_system").into_owned());
            let state = state.clone();
            let current_choice = output_device.clone();
            Button::new("output-device-picker")
                .outline()
                .icon(lucide("volume-2"))
                .label(output_device_label)
                .max_w(sz(300.))
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                    let devices = mono_audio::list_output_devices();
                    let state_sys = state.clone();
                    let mut menu = menu.item(
                        PopupMenuItem::new(t!("settings.output_device_system"))
                            .checked(current_choice.is_none())
                            .on_click(move |_, _, cx| {
                                state_sys.update(cx, |s, cx| s.set_output_device(None, cx))
                            }),
                    );
                    if !devices.is_empty() {
                        menu = menu.separator();
                    }
                    for dev in devices {
                        let state = state.clone();
                        let name = dev.name.clone();
                        let label = if dev.is_default {
                            t!("settings.output_device_default_tag", name = dev.name).into_owned()
                        } else {
                            dev.name
                        };
                        let checked = current_choice.as_deref() == Some(name.as_str());
                        menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                            move |_, _, cx| {
                                let name = name.clone();
                                state.update(cx, |s, cx| s.set_output_device(Some(name), cx))
                            },
                        ));
                    }
                    menu
                })
                .into_any_element()
        };

        let wasapi_supported = mono_audio::supports_wasapi_exclusive();
        let asio_supported = mono_audio::supports_asio();
        let output_mode_hint = if !wasapi_supported && !asio_supported {
            t!("settings.wasapi_unsupported_hint").into_owned()
        } else if let Some(reason) = &signal_path.exclusive_fallback {
            if output_mode == OutputMode::Asio {
                t!("signal_path.asio_fallback_reason", reason = reason).into_owned()
            } else {
                t!("signal_path.fallback_reason", reason = reason).into_owned()
            }
        } else if signal_path.bit_perfect {
            t!(
                "settings.wasapi_active_bp_hint",
                rate = super::audio_controls::format_sample_rate(
                    signal_path.output_sample_rate.unwrap_or(0)
                ),
                fmt = signal_path.output_sample_format.as_deref().unwrap_or("PCM")
            )
            .into_owned()
        } else if signal_path.output_mode == OutputMode::Asio {
            t!("settings.asio_active_dsp_hint").into_owned()
        } else if signal_path.output_mode == OutputMode::WasapiExclusive {
            t!("settings.wasapi_active_dsp_hint").into_owned()
        } else if output_mode == OutputMode::Asio {
            t!("settings.asio_hint").into_owned()
        } else {
            t!("settings.output_mode_hint").into_owned()
        };
        let output_mode_modes = [
            (
                OutputMode::Shared,
                "shared",
                t!("settings.mode_shared"),
                true,
            ),
            (
                OutputMode::WasapiExclusive,
                "wasapi",
                t!("settings.mode_wasapi"),
                wasapi_supported,
            ),
            (
                OutputMode::Asio,
                "asio",
                t!("settings.mode_asio"),
                asio_supported,
            ),
        ];
        let output_mode_toggle =
            h_flex()
                .flex_wrap()
                .gap_2()
                .children(
                    output_mode_modes
                        .into_iter()
                        .map(|(mode, key, label, supported)| {
                            let state = state.clone();
                            let selected = output_mode == mode;
                            Button::new(SharedString::from(format!("output-mode-{key}")))
                                .label(label)
                                .disabled(!supported)
                                .selected(selected)
                                .when(selected, |b| b.primary())
                                .when(!selected, |b| b.outline())
                                .on_click(move |_, _, cx| {
                                    state.update(cx, |s, cx| s.set_output_mode(mode, cx))
                                })
                        }),
                );

        let crossfade_row = h_flex().flex_wrap().gap_2().children(
            super::audio_controls::CROSSFADE_OPTIONS.iter().map(|&ms| {
                let state = state.clone();
                let label = if ms == 0 {
                    t!("settings.gapless_0s").into_owned()
                } else {
                    super::audio_controls::format_crossfade_short(ms)
                };
                let selected = crossfade_ms == ms;
                Button::new(SharedString::from(format!("xfade-{ms}")))
                    .small()
                    .label(label.clone())
                    .animated_selection(selected, cx)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_crossfade_ms(ms, cx)))
            }),
        );

        let replay_gain_row =
            h_flex()
                .flex_wrap()
                .gap_2()
                .children(ReplayGainMode::ALL.iter().map(|&mode| {
                    let state = state.clone();
                    let selected = rg_mode == mode;
                    let key = match mode {
                        ReplayGainMode::Off => "off",
                        ReplayGainMode::Track => "track",
                        ReplayGainMode::Album => "album",
                    };
                    Button::new(SharedString::from(format!("rg-{key}")))
                        .label(super::audio_controls::replay_gain_mode_label(mode))
                        .animated_selection(selected, cx)
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| s.set_replay_gain_mode(mode, cx))
                        })
                }));

        let local_takeover_toggle = h_flex()
            .gap_2()
            .child({
                let state = state.clone();
                Button::new("takeover-on")
                    .label(t!("common.on"))
                    .animated_selection(prefer_local_lossless, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_prefer_local_lossless(true, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("takeover-off")
                    .label(t!("common.off"))
                    .animated_selection(!prefer_local_lossless, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_prefer_local_lossless(false, cx))
                    })
            });

        let quality_row = h_flex()
            .flex_wrap()
            .gap_2()
            .children(Quality::ALL.iter().map(|&q| {
                let state = state.clone();
                Button::new(SharedString::from(format!("q-{}", q.label())))
                    .label(q.label())
                    .animated_selection(q == quality, cx)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_quality(q, cx)))
            }));

        let cache_limits: [(u64, String); 5] = [
            (0, t!("settings.cache_off").into_owned()),
            (256, "256 MB".into()),
            (512, "512 MB".into()),
            (1024, "1 GB".into()),
            (2048, "2 GB".into()),
        ];
        let cache_used_mb = cache_stats.bytes as f64 / (1024.0 * 1024.0);
        let cache_hint = if cache_stats.files == 0 {
            t!("settings.cache_empty_hint").into_owned()
        } else {
            t!(
                "settings.cache_used_hint",
                files = cache_stats.files,
                mb = format!("{cache_used_mb:.1}")
            )
            .into_owned()
        };
        let cache_controls = h_flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .children(cache_limits.iter().map(|(mb, label)| {
                let state = state.clone();
                let mb = *mb;
                let selected = audio_cache_mb == mb;
                Button::new(SharedString::from(format!("cache-{mb}")))
                    .label(label.clone())
                    .small()
                    .animated_selection(selected, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_audio_cache_mb(mb, cx))
                    })
            }))
            .child({
                let state = state.clone();
                Button::new("clear-audio-cache")
                    .label(t!("common.clear"))
                    .small()
                    .outline()
                    .disabled(cache_stats.files == 0)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.clear_audio_cache(cx)))
            });

        section(t!("settings.playback").as_ref(), None, cx)
            .child(
                v_flex()
                    .gap_3()
                    .child(row(
                        t!("settings.output_mode").as_ref(),
                        &output_mode_hint,
                        output_mode_toggle.into_any_element(),
                    ))
                    .child(row(
                        output_device_title.as_ref(),
                        &output_device_hint,
                        output_device_control,
                    ))
                    .child(row(
                        t!("settings.gapless_crossfade").as_ref(),
                        t!("settings.gapless_crossfade_hint").as_ref(),
                        crossfade_row.into_any_element(),
                    ))
                    .child(row(
                        t!("settings.replay_gain").as_ref(),
                        t!("settings.replay_gain_hint").as_ref(),
                        replay_gain_row.into_any_element(),
                    ))
                    .child(row(
                        t!("settings.local_takeover").as_ref(),
                        t!("settings.local_takeover_hint").as_ref(),
                        local_takeover_toggle.into_any_element(),
                    ))
                    .child(row(
                        t!("settings.quality").as_ref(),
                        t!("settings.quality_hint").as_ref(),
                        quality_row.into_any_element(),
                    ))
                    .child(row(
                        t!("settings.audio_cache").as_ref(),
                        &cache_hint,
                        cache_controls.into_any_element(),
                    )),
            )
            .into_any_element()
    }

    fn render_desktop_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let close_to_tray = s.settings.close_to_tray;
        let global_hotkeys = s.settings.global_hotkeys;
        let muted = cx.theme().muted_foreground;
        let row =
            |label: &str, hint: &str, control: AnyElement| settings_row(label, hint, control, cx);
        // ---- Desktop & hotkeys
        let close_behavior_row = h_flex()
            .flex_wrap()
            .gap_2()
            .child({
                let state = state.clone();
                Button::new("close-tray")
                    .label(t!("settings.minimize_to_tray"))
                    .animated_selection(close_to_tray, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_close_to_tray(true, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("close-quit")
                    .label(t!("settings.quit_directly"))
                    .animated_selection(!close_to_tray, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_close_to_tray(false, cx))
                    })
            });

        let hotkeys_toggle = h_flex()
            .gap_2()
            .child({
                let state = state.clone();
                Button::new("hotkeys-on")
                    .label(t!("common.on"))
                    .animated_selection(global_hotkeys, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_global_hotkeys(true, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("hotkeys-off")
                    .label(t!("common.off"))
                    .animated_selection(!global_hotkeys, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_global_hotkeys(false, cx))
                    })
            });

        let hotkeys_cheat_sheet = h_flex().flex_wrap().gap_2().children(
            crate::hotkeys::shortcut_labels()
                .into_iter()
                .map(|(keys, desc)| {
                    h_flex()
                        .gap_1p5()
                        .px_2p5()
                        .py_1()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().secondary)
                        .text_xs()
                        .child(div().font_semibold().child(keys))
                        .child(div().text_color(muted).child(desc))
                }),
        );

        section(t!("settings.desktop").as_ref(), None, cx)
            .child(
                v_flex()
                    .gap_3()
                    .child(row(
                        t!("settings.close_behavior").as_ref(),
                        t!("settings.close_behavior_hint").as_ref(),
                        close_behavior_row.into_any_element(),
                    ))
                    .child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .px_5()
                            .py_4()
                            .gap_3()
                            .rounded(cx.theme().radius_lg)
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().background)
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .flex_wrap()
                                    .justify_between()
                                    .gap_x_4()
                                    .gap_y_3()
                                    .items_center()
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w(sz(200.))
                                            .gap_1()
                                            .child(
                                                div()
                                                    .font_semibold()
                                                    .child(t!("settings.global_hotkeys")),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .text_sm()
                                                    .text_color(muted)
                                                    .child(t!("settings.global_hotkeys_hint")),
                                            ),
                                    )
                                    .child(div().flex_none().child(hotkeys_toggle)),
                            )
                            .when(global_hotkeys, |d| d.child(hotkeys_cheat_sheet)),
                    ),
            )
            .into_any_element()
    }

    fn render_interface_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let ui_scale = s.settings.ui_scale;
        let language = s.settings.language;
        let row =
            |label: &str, hint: &str, control: AnyElement| settings_row(label, hint, control, cx);
        // ---- Interface
        let scale_row = h_flex()
            .flex_wrap()
            .gap_2()
            .children(SCALES.iter().map(|&(v, label)| {
                let state = state.clone();
                let selected = (v - ui_scale).abs() < 0.01;
                Button::new(SharedString::from(format!("scale-{label}")))
                    .label(label)
                    .animated_selection(selected, cx)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_ui_scale(v, cx)))
            }));
        let language_row = h_flex()
            .flex_wrap()
            .gap_2()
            .children(Language::ALL.iter().map(|&lang| {
                let state = state.clone();
                let selected = language == lang;
                Button::new(SharedString::from(format!("lang-{}", lang.key())))
                    .label(lang.label())
                    .animated_selection(selected, cx)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_language(lang, cx)))
            }));

        section(t!("settings.interface").as_ref(), None, cx)
            .child(
                v_flex()
                    .gap_3()
                    .child(row(
                        t!("settings.sidebar_position").as_ref(),
                        "",
                        h_flex()
                            .gap_2()
                            .children(
                                [
                                    (false, t!("settings.side_left")),
                                    (true, t!("settings.side_right")),
                                ]
                                .into_iter()
                                .map(|(right, label)| {
                                    let state = state.clone();
                                    Button::new(if right { "side-right" } else { "side-left" })
                                        .label(label)
                                        .animated_selection(s.settings.sidebar_right == right, cx)
                                        .on_click(move |_, _, cx| {
                                            state.update(cx, |s, cx| s.position_sidebar(right, cx))
                                        })
                                }),
                            )
                            .into_any_element(),
                    ))
                    .child(row(
                        t!("settings.language").as_ref(),
                        t!("settings.language_hint").as_ref(),
                        language_row.into_any_element(),
                    ))
                    .child(row(
                        t!("settings.scale").as_ref(),
                        t!("settings.scale_hint").as_ref(),
                        scale_row.into_any_element(),
                    )),
            )
            .into_any_element()
    }
}

impl Focusable for SettingsWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);
        super::widgets::set_device_scale(window.scale_factor());

        let body = v_flex()
            .w_full()
            .min_w_0()
            .max_w(sz(780.))
            .mx_auto()
            .child(self.render_sources_section(cx))
            .child(self.render_playback_section(cx))
            .child(section(
                t!("settings.eq_section").as_ref(),
                Some(t!("settings.eq_section_hint").as_ref()),
                cx,
            ))
            .child(self.render_peq_section(cx))
            .child(self.render_desktop_section(cx))
            .child(self.render_interface_section(cx))
            .child(self.render_appearance_section(cx))
            .child(section(t!("settings.about").as_ref(), None, cx))
            .child(self.render_about_and_updates(cx));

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
                        .child(t!("settings.title")),
                ),
            );

        v_flex()
            .image_cache(self.image_cache.clone())
            .id("mono-settings-window")
            .key_context("SettingsWindow")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CloseSettings, window, _| {
                window.remove_window();
            }))
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.smooth_scroll.interceptor())
            .child(title_bar)
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(div().w_full().min_w_0().px_7().pt_5().pb_12().child(body)),
            )
    }
}
