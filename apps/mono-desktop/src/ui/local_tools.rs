use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use rust_i18n::t;

use super::MonoApp;
use super::widgets::sz;
use crate::state::AppState;

pub(super) fn choose_import(
    state: Entity<AppState>,
    address: Option<String>,
    extension: bool,
    cx: &mut App,
) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: extension,
        directories: !extension,
        multiple: false,
        prompt: Some(
            if extension {
                t!("tracks.extension")
            } else {
                t!("tracks.destination")
            }
            .into(),
        ),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = rx.await
            && let Some(path) = paths.into_iter().next()
        {
            state.update(cx, |s, cx| {
                if extension {
                    s.install_extension(path, cx)
                } else {
                    s.import_audio(path, address, cx)
                }
            });
        }
    })
    .detach();
}

pub(super) fn network_dialog(
    state: Entity<AppState>,
    upnp: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let input = cx.new(|cx| {
        InputState::new(window, cx).placeholder(if upnp {
            t!("tracks.device_address")
        } else {
            t!("tracks.folder_address")
        })
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let field = input.clone();
        let state = state.clone();
        dialog
            .title(if upnp {
                t!("tracks.upnp_import")
            } else {
                t!("tracks.network_folder")
            })
            .w(sz(480.))
            .child(
                v_flex().gap_3().child(Input::new(&input)).child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("network-cancel")
                                .outline()
                                .label(t!("common.cancel"))
                                .on_click(|_, w, cx| w.close_dialog(cx)),
                        )
                        .child(
                            Button::new("network-save")
                                .primary()
                                .label(if upnp {
                                    t!("tracks.destination")
                                } else {
                                    t!("common.save")
                                })
                                .on_click(move |_, w, cx| {
                                    let address = field.read(cx).value().trim().to_owned();
                                    if address.is_empty() {
                                        return;
                                    }
                                    w.close_dialog(cx);
                                    if upnp {
                                        choose_import(state.clone(), Some(address), false, cx)
                                    } else {
                                        state.update(cx, |s, cx| {
                                            s.mount_library(address.into(), cx)
                                        });
                                    }
                                }),
                        ),
                ),
            )
    });
}

/// Pick audio files, CUE sheets or playlists and play them.
pub(super) fn open_files(state: Entity<AppState>, cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(t!("tracks.open_files").into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = rx.await {
            state.update(cx, |s, cx| s.open_files(paths, cx));
        }
    })
    .detach();
}

pub(super) fn import_playlist(state: Entity<AppState>, cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t!("tracks.playlist_import").into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = rx.await
            && let Some(path) = paths.into_iter().next()
        {
            state.update(cx, |s, cx| s.import_local_playlist(path, cx));
        }
    })
    .detach();
}

pub(super) fn export_playlist(state: Entity<AppState>, id: String, cx: &mut App) {
    let directory = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let rx = cx.prompt_for_new_path(&directory, Some("playlist.m3u8"));
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(path))) = rx.await {
            state.update(cx, |s, cx| s.export_local_playlist(id, path, cx));
        }
    })
    .detach();
}

impl MonoApp {
    pub(super) fn open_tag_editor(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inputs = [
            "tracks.tag_title",
            "tracks.tag_artist",
            "tracks.tag_album",
            "tracks.tag_genre",
        ]
        .map(|key| cx.new(|cx| InputState::new(window, cx).placeholder(t!(key))));
        let state = self.state.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let fields = inputs.clone();
            let state = state.clone();
            let ids = ids.clone();
            dialog.title(t!("tracks.edit_tags")).w(sz(480.)).child(
                v_flex()
                    .gap_3()
                    .pt_2()
                    .child(t!("tracks.tag_write_warning", count = ids.len()).into_owned())
                    .children(inputs.iter().map(Input::new))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("tag-cancel")
                                    .outline()
                                    .label(t!("common.cancel"))
                                    .on_click(|_, w, cx| w.close_dialog(cx)),
                            )
                            .child(
                                Button::new("tag-save")
                                    .primary()
                                    .label(t!("common.save"))
                                    .on_click(move |_, w, cx| {
                                        let [title, artist, album, genre] =
                                            fields.each_ref().map(|input| {
                                                let value = input.read(cx).value();
                                                let value = value.trim();
                                                (!value.is_empty()).then(|| value.to_owned())
                                            });
                                        if title.is_none()
                                            && artist.is_none()
                                            && album.is_none()
                                            && genre.is_none()
                                        {
                                            return;
                                        }
                                        let patch = mono_provider_local::TagPatch {
                                            title,
                                            artist,
                                            album,
                                            genre,
                                        };
                                        if state.update(cx, |s, cx| {
                                            s.edit_local_tags(ids.clone(), patch, cx)
                                        }) {
                                            w.close_dialog(cx);
                                        }
                                    }),
                            ),
                    ),
            )
        });
    }
    pub(super) fn open_smart_playlist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx
            .new(|cx| InputState::new(window, cx).placeholder(t!("settings.new_name_placeholder")));
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("tracks.query_example")));
        let state = self.state.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (name_ok, query_ok, state) = (name.clone(), query.clone(), state.clone());
            dialog.title(t!("tracks.smart_playlist")).w(sz(560.)).child(
                v_flex()
                    .gap_3()
                    .pt_2()
                    .child(Input::new(&name))
                    .child(Input::new(&query))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("smart-cancel")
                                    .outline()
                                    .label(t!("common.cancel"))
                                    .on_click(|_, w, cx| w.close_dialog(cx)),
                            )
                            .child(
                                Button::new("smart-save")
                                    .primary()
                                    .label(t!("common.save"))
                                    .on_click(move |_, w, cx| {
                                        let name = name_ok.read(cx).value();
                                        let query = query_ok.read(cx).value();
                                        if state.update(cx, |s, cx| {
                                            s.save_smart_playlist(&name, &query, cx)
                                        }) {
                                            w.close_dialog(cx);
                                        }
                                    }),
                            ),
                    ),
            )
        });
    }
}
