//! Standalone settings window and music-source (account + local folder) management.

use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Selectable as _, Sizable as _, StyledExt as _, TitleBar,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{ProviderId, Quality};
use rust_i18n::t;

use crate::assets::own;
use crate::i18n::Language;
use crate::state::{AppEvent, AppState};
use crate::updater::{UpdateChannel, UpdateStatus};

use super::login::open_login_dialog;
use super::widgets::{lucide, own_icon, sz, thumb};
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
                    let ok = sub_state
                        .update(cx, |s, cx| s.create_hybrid_playlist(name, track, cx));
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
    focus: FocusHandle,
    smooth_scroll: crate::smooth_scroll::SmoothScroll,
    _touch: Option<crate::touch::WindowsTouch>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsWindow {
    pub(super) fn new(
        state: Entity<AppState>,
        image_cache: Entity<crate::image_cache::LruImageCache>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.set_window_title(&format!("{} - Mono", t!("settings.title")));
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
            focus,
            smooth_scroll: Default::default(),
            _touch: crate::touch::WindowsTouch::install(window, cx),
            _subscriptions: subscriptions,
        }
    }

    #[inline(never)]
    fn render_about_and_updates(&self, cx: &App) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let update_channel = s.settings.update_channel;
        let auto_check_updates = s.settings.auto_check_updates;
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
                        .selected(selected)
                        .when(selected, |b| b.primary())
                        .when(!selected, |b| b.outline())
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| s.set_update_channel(ch, cx))
                        })
                }));
        let auto_update_toggle = h_flex()
            .gap_2()
            .child({
                let state = state.clone();
                Button::new("auto-upd-on")
                    .label(t!("common.on"))
                    .selected(auto_check_updates)
                    .when(auto_check_updates, |b| b.primary())
                    .when(!auto_check_updates, |b| b.outline())
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_auto_check_updates(true, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("auto-upd-off")
                    .label(t!("common.off"))
                    .selected(!auto_check_updates)
                    .when(!auto_check_updates, |b| b.primary())
                    .when(auto_check_updates, |b| b.outline())
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_auto_check_updates(false, cx))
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
}

impl Focusable for SettingsWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(sz(16.));
        super::widgets::set_device_scale(window.scale_factor());

        let state = self.state.clone();
        let s = self.state.read(cx);
        let primary = s.primary();
        let available = s.available_providers();
        let quality = s.settings.quality;
        let output_device = s.settings.output_device.clone();
        let active_output_device = s.active_output_device();
        let ui_scale = s.settings.ui_scale;
        let language = s.settings.language;
        let close_to_tray = s.settings.close_to_tray;
        let global_hotkeys = s.settings.global_hotkeys;
        let audio_cache_mb = s.settings.audio_cache_mb;
        let cache_stats = s.audio_cache_stats();
        let local_folders = s.local_folders.clone();
        let local_count = s.local_track_count;
        let local_scanning = s.local_scanning;
        let local_enriching = s.local_enriching;
        let muted = cx.theme().muted_foreground;

        // ---- Music sources (implemented providers first, coming-soon below)
        let mut sources = v_flex().gap_3();
        let mut ordered_providers: Vec<ProviderId> = ProviderId::ALL.to_vec();
        ordered_providers.sort_by_key(|id| !available.contains(id));
        for id in ordered_providers {
            let implemented = available.contains(&id);
            let caps = s.provider_caps(id);

            // Local music gets a dedicated folder-management card.
            if id == ProviderId::Local && implemented {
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
                                                .disabled(
                                                    local_scanning || local_folders.is_empty(),
                                                )
                                                .on_click(move |_, _, cx| {
                                                    state_scan
                                                        .update(cx, |s, cx| s.rescan_local(cx));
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
                continue;
            }

            let account = s.account(id);
            let user = account.and_then(|a| a.user.clone());
            let restoring = account.is_some_and(|a| a.restoring);

            let status: AnyElement = if !implemented {
                Tag::secondary()
                    .child(t!("settings.coming_soon"))
                    .into_any_element()
            } else if let Some(u) = &user {
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Avatar::new()
                            .small()
                            .name(u.nickname.clone())
                            .when_some(u.avatar_url.clone(), |a, url| a.src(thumb(&url, 28.))),
                    )
                    .child(div().text_sm().child(u.nickname.clone()))
                    .child(Tag::success().small().child(t!("settings.connected")))
                    .into_any_element()
            } else if restoring {
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(t!("settings.restoring"))
                    .into_any_element()
            } else {
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(t!("settings.not_signed_in"))
                    .into_any_element()
            };

            let mut actions = h_flex().gap_2().items_center();
            if implemented {
                if caps.has(mono_core::Capability::Home) {
                    if id == primary {
                        actions = actions.child(
                            Tag::primary()
                                .outline()
                                .small()
                                .child(t!("settings.home_source")),
                        );
                    } else {
                        let state = state.clone();
                        actions = actions.child(
                            Button::new(SharedString::from(format!("primary-{}", id.key())))
                                .label(t!("settings.set_home_source"))
                                .outline()
                                .on_click(move |_, _, cx| {
                                    state.update(cx, |s, cx| s.set_primary(id, cx))
                                }),
                        );
                    }
                }
                if user.is_some() {
                    let state = state.clone();
                    actions = actions.child(
                        Button::new(SharedString::from(format!("logout-{}", id.key())))
                            .label(t!("settings.logout"))
                            .outline()
                            .on_click(move |_, window, cx| {
                                let state = state.clone();
                                window.open_alert_dialog(cx, move |alert, _, _| {
                                    let state = state.clone();
                                    alert
                                        .title(t!("settings.logout_title", provider = id.name()))
                                        .description(t!("settings.logout_desc"))
                                        .confirm()
                                        .ok_text(t!("settings.logout"))
                                        .ok_variant(ButtonVariant::Danger)
                                        .on_ok(move |_, _, cx| {
                                            state.update(cx, |s, cx| s.logout(id, cx));
                                            true
                                        })
                                });
                            }),
                    );
                } else if !restoring {
                    let login_label = match caps.login_methods.first() {
                        Some(mono_core::LoginMethod::Qr(_)) => t!("settings.qr_login"),
                        Some(mono_core::LoginMethod::OAuthPkce) => t!("settings.browser_login"),
                        _ => t!("settings.login_account"),
                    };
                    actions = actions.child(
                        Button::new(SharedString::from(format!("login-{}", id.key())))
                            .primary()
                            .label(login_label)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                open_login_dialog(this.state.clone(), id, window, cx)
                            })),
                    );
                }
            }

            sources = sources.child(
                card(cx)
                    .when(!implemented, |c| c.opacity(0.6))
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
                                    .child(id.description()),
                            ),
                    )
                    .child(status)
                    .child(actions),
            );
        }

        // ---- Playback
        let output_device_hint = match (&output_device, &active_output_device) {
            (None, Some(active)) => {
                t!("settings.output_device_follow_hint", device = active).into_owned()
            }
            (None, None) => t!("settings.output_device_follow_empty_hint").into_owned(),
            (Some(selected), Some(active)) if selected != active => {
                t!("settings.output_device_fallback_hint", device = active).into_owned()
            }
            (Some(_), _) => t!("settings.output_device_pinned_hint").into_owned(),
        };
        let output_device_label = output_device
            .clone()
            .unwrap_or_else(|| t!("settings.output_device_system").into_owned());
        let output_device_control = {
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
        };

        let quality_row = h_flex()
            .flex_wrap()
            .gap_2()
            .children(Quality::ALL.iter().map(|&q| {
                let state = state.clone();
                Button::new(SharedString::from(format!("q-{}", q.label())))
                    .label(q.label())
                    .selected(q == quality)
                    .when(q == quality, |b| b.primary())
                    .when(q != quality, |b| b.outline())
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
                    .selected(selected)
                    .when(selected, |b| b.primary())
                    .when(!selected, |b| b.outline())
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

        // ---- Desktop & hotkeys
        let close_behavior_row = h_flex()
            .flex_wrap()
            .gap_2()
            .child({
                let state = state.clone();
                Button::new("close-tray")
                    .label(t!("settings.minimize_to_tray"))
                    .selected(close_to_tray)
                    .when(close_to_tray, |b| b.primary())
                    .when(!close_to_tray, |b| b.outline())
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_close_to_tray(true, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("close-quit")
                    .label(t!("settings.quit_directly"))
                    .selected(!close_to_tray)
                    .when(!close_to_tray, |b| b.primary())
                    .when(close_to_tray, |b| b.outline())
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
                    .selected(global_hotkeys)
                    .when(global_hotkeys, |b| b.primary())
                    .when(!global_hotkeys, |b| b.outline())
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_global_hotkeys(true, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("hotkeys-off")
                    .label(t!("common.off"))
                    .selected(!global_hotkeys)
                    .when(!global_hotkeys, |b| b.primary())
                    .when(global_hotkeys, |b| b.outline())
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

        // ---- Interface
        let scale_row = h_flex()
            .flex_wrap()
            .gap_2()
            .children(SCALES.iter().map(|&(v, label)| {
                let state = state.clone();
                let selected = (v - ui_scale).abs() < 0.01;
                Button::new(SharedString::from(format!("scale-{label}")))
                    .label(label)
                    .selected(selected)
                    .when(selected, |b| b.primary())
                    .when(!selected, |b| b.outline())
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
                    .selected(selected)
                    .when(selected, |b| b.primary())
                    .when(!selected, |b| b.outline())
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_language(lang, cx)))
            }));
        let theme_path = crate::theme::theme_path();

        let row =
            |label: &str, hint: &str, control: AnyElement| settings_row(label, hint, control, cx);

        let body = v_flex()
            .w_full()
            .min_w_0()
            .max_w(sz(780.))
            .mx_auto()
            .child(
                section(
                    t!("settings.sources_title").as_ref(),
                    Some(t!("settings.sources_hint").as_ref()),
                    cx,
                )
                .mt_2(),
            )
            .child(sources)
            .child(section(t!("settings.playback").as_ref(), None, cx))
            .child(
                v_flex()
                    .gap_3()
                    .child(row(
                        t!("settings.output_device").as_ref(),
                        &output_device_hint,
                        output_device_control.into_any_element(),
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
            .child(section(t!("settings.desktop").as_ref(), None, cx))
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
            .child(section(t!("settings.interface").as_ref(), None, cx))
            .child(
                v_flex()
                    .gap_3()
                    .child(row(
                        t!("settings.language").as_ref(),
                        t!("settings.language_hint").as_ref(),
                        language_row.into_any_element(),
                    ))
                    .child(row(
                        t!("settings.scale").as_ref(),
                        t!("settings.scale_hint").as_ref(),
                        scale_row.into_any_element(),
                    ))
                    .child(row(
                        t!("settings.theme").as_ref(),
                        &t!("settings.theme_hint", path = theme_path.display()),
                        Button::new("open-theme")
                            .label(t!("settings.open_theme"))
                            .outline()
                            .on_click(move |_, _, cx| cx.open_with_system(&theme_path))
                            .into_any_element(),
                    )),
            )
            .child(section(t!("settings.about").as_ref(), None, cx))
            .child(self.render_about_and_updates(cx));

        let theme = cx.theme();
        let title_bar = TitleBar::new()
            .h(sz(44.))
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .size(sz(24.))
                            .rounded(sz(7.))
                            .bg(theme.primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.primary_foreground)
                            .child(own_icon(own::LOGO).size(sz(15.))),
                    )
                    .child(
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
