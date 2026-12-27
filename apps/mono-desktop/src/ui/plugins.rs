//! The plugin manager, a page of the settings: add, update, switch and delete
//! plugins. It lists plugins by what they are for and knows nothing else about
//! the kinds, so a new kind only needs a heading here.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::ProviderId;
use mono_runtime::state::lx_sources::LxSourceEntry;
use mono_runtime::state::plugins::{
    Candidate, Manifest, Plugin, PluginKind, PluginOrigin, fetch_plugin, plugins_folder,
};
use rust_i18n::t;

use crate::state::AppState;

use super::settings::{rows_card, section_group};
use super::widgets::{lucide, provider_icon, sz};

const KINDS: [PluginKind; 2] = [PluginKind::Provider, PluginKind::Unknown];

fn kind_title(kind: PluginKind) -> String {
    match kind {
        PluginKind::Provider => t!("plugins.kind_provider").into_owned(),
        PluginKind::Unknown => t!("plugins.kind_unknown").into_owned(),
    }
}

fn plugin_name(id: &str) -> String {
    ProviderId::from_key(id).map_or_else(|| id.into(), |id| id.name().into_owned())
}

pub(super) struct PluginsPanel {
    state: Entity<AppState>,
    /// A plugin is being downloaded or tried out.
    fetching: bool,
    _subscription: Subscription,
}

impl PluginsPanel {
    pub(super) fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            fetching: false,
            _subscription: subscription,
        }
    }

    fn pick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("plugins.pick_file").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.fetch(path.to_string_lossy().into_owned(), None, window, cx)
                });
            }
        })
        .detach();
    }

    fn ask_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://…/plugin.monoplugin"));
        let focus = input.clone();
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let this = this.clone();
            let submitted = input.clone();
            let submit = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.submit_address(&submitted, window, cx));
            });
            let entered = submit.clone();
            // Enter; `submit_address` closes the dialog once the address is fine.
            let dialog = dialog.on_ok(move |_, window, cx| {
                entered(window, cx);
                false
            });
            dialog.title(t!("plugins.add_address")).w(sz(460.)).child(
                v_flex()
                    .gap_4()
                    .pt_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("plugins.address_hint")),
                    )
                    .child(Input::new(&input))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("address-cancel")
                                    .label(t!("common.cancel"))
                                    .outline()
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("address-ok")
                                    .label(t!("plugins.continue"))
                                    .primary()
                                    .on_click(move |_, window, cx| submit(window, cx)),
                            ),
                    ),
            )
        });
        // The dialog takes the focus when it opens.
        focus.update(cx, |input, cx| input.focus(window, cx));
    }

    fn submit_address(
        &mut self,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let address = input.read(cx).value().trim().to_string();
        if !address.starts_with("https://") {
            window.push_notification(
                Notification::error(t!("plugins.https_only").into_owned()),
                cx,
            );
            return;
        }
        window.close_dialog(cx);
        self.fetch(address, None, window, cx);
    }

    /// Get a plugin and ask before it is installed. `current` is the plugin
    /// this should be an update of.
    fn fetch(
        &mut self,
        from: String,
        current: Option<Plugin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.fetching {
            return;
        }
        self.fetching = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = fetch_plugin(from).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.fetching = false;
                cx.notify();
                let note = match result {
                    Ok(new) => match current {
                        Some(old) if old.id() != new.manifest.platform.id => {
                            Notification::error(t!("plugins.other_plugin").into_owned())
                        }
                        Some(old) if old.manifest == new.manifest => Notification::new().message(
                            t!("plugins.up_to_date", version = old.manifest.version).into_owned(),
                        ),
                        _ => return this.confirm_install(new, window, cx),
                    },
                    Err(e) => Notification::error(
                        t!("plugins.unusable", error = format!("{e:#}")).into_owned(),
                    ),
                };
                window.push_notification(note, cx);
            });
        })
        .detach();
    }

    fn confirm_install(&mut self, new: Candidate, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let s = state.read(cx);
        let manifest = &new.manifest;
        let id = &manifest.platform.id;
        let old = s.plugins().into_iter().find(|p| p.id() == id);
        let version = match &old {
            Some(old) => format!("{} → {}", old.manifest.version, manifest.version),
            None => manifest.version.clone(),
        };
        let title = t!("plugins.install_title", name = new.name()).into_owned();
        let takes_over = ProviderId::from_key(id).is_some_and(|id| s.has_saved_accounts(id));
        let hosts = manifest.hosts.join("\n");
        let from = new.source.clone();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let theme = cx.theme();
            let fact = |label: String, text: String| {
                h_flex()
                    .items_start()
                    .gap_3()
                    .text_sm()
                    .child(
                        div()
                            .w(sz(72.))
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                    .child(div().flex_1().min_w_0().child(text))
            };
            let (state, new) = (state.clone(), new.clone());
            alert
                .title(title.clone())
                .description(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .child(fact(t!("plugins.version").into_owned(), version.clone()))
                        .when_some(from.clone(), |d, from| {
                            d.child(fact(t!("plugins.source").into_owned(), from))
                        })
                        .child(fact(t!("plugins.servers").into_owned(), hosts.clone()))
                        .child(
                            div()
                                .pt_1()
                                .text_sm()
                                .text_color(theme.warning)
                                .child(t!("plugins.unreviewed")),
                        )
                        .when(takes_over, |d| {
                            d.child(
                                div()
                                    .text_sm()
                                    .text_color(theme.warning)
                                    .child(t!("plugins.takes_over")),
                            )
                        }),
                )
                .confirm()
                .ok_text(t!("plugins.install"))
                .on_ok(move |_, _, cx| {
                    state.update(cx, |s, cx| s.install_plugin(new.clone(), cx));
                    true
                })
        });
    }

    fn confirm_remove(&self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let with_data = std::rc::Rc::new(std::cell::Cell::new(false));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (state, id) = (state.clone(), id.clone());
            let (chosen, with_data) = (with_data.clone(), with_data.clone());
            alert
                .title(t!("plugins.remove_title", name = plugin_name(&id)).into_owned())
                .description(
                    v_flex()
                        .w_full()
                        .gap_3()
                        .child(t!("plugins.remove_hint").into_owned())
                        .child(
                            Checkbox::new("remove-data")
                                .label(t!("plugins.remove_data").into_owned())
                                .checked(chosen.get())
                                .on_change(move |on, window, _| {
                                    chosen.set(*on);
                                    window.refresh();
                                }),
                        ),
                )
                .confirm()
                .ok_text(t!("plugins.remove"))
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    state.update(cx, |s, cx| s.remove_plugin(&id, with_data.get(), cx));
                    true
                })
        });
    }

    fn render_plugin(&self, plugin: &Plugin, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let id = plugin.id().to_string();
        let starting = self.state.read(cx).is_starting(&id);
        let on = plugin.active();
        let origin = match plugin.origin {
            PluginOrigin::Preinstalled => None,
            PluginOrigin::Installed => Some(t!("plugins.origin_installed")),
            PluginOrigin::Development => Some(t!("plugins.origin_development")),
        };
        let state = self.state.clone();

        let toggled = id.clone();
        let controls = h_flex()
            .gap_2()
            .items_center()
            .when(starting, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("plugins.starting")),
                )
            })
            .child(
                Switch::new(SharedString::from(format!("enable-{id}")))
                    .checked(on)
                    .disabled(!plugin.supported())
                    .accessibility_label(plugin_name(&id))
                    .on_click(move |on, _, cx| {
                        let on = *on;
                        state.update(cx, |s, cx| s.set_plugin_enabled(&toggled, on, cx))
                    }),
            )
            .child(self.render_menu(plugin, cx));

        let (manifest, tag) = (&plugin.manifest, origin.map(|o| o.into_owned()));
        self.render_row(manifest, on, tag, controls, cx)
    }

    /// A plugin that comes with the app and isn't installed.
    fn render_available(&self, manifest: &Manifest, cx: &mut Context<Self>) -> AnyElement {
        let id = manifest.platform.id.clone();
        let state = self.state.clone();
        let add = Button::new(SharedString::from(format!("add-{id}")))
            .small()
            .outline()
            .icon(lucide("plus"))
            .label(t!("plugins.install"))
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.restore_plugin(&id, cx)));
        self.render_row(manifest, false, None, add, cx)
    }

    fn render_row(
        &self,
        manifest: &Manifest,
        on: bool,
        tag: Option<String>,
        controls: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let id = &manifest.platform.id;
        let platform = ProviderId::from_key(id);
        h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_3p5()
            .px_4()
            .py_3p5()
            .child(
                div()
                    .size(sz(38.))
                    .flex_none()
                    .rounded(sz(10.))
                    .bg(rgb(platform.map_or(0x6b7280, ProviderId::color)))
                    .when(!on, |d| d.opacity(0.45))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(white())
                    .child(
                        platform
                            .filter(|id| id.platform().is_some())
                            .map_or_else(|| lucide("puzzle"), provider_icon)
                            .size(sz(20.)),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .items_center()
                            .child(div().truncate().font_medium().child(plugin_name(id)))
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(manifest.version.clone()),
                            )
                            .children(tag.map(|tag| Tag::secondary().small().child(tag))),
                    )
                    .child(div().truncate().text_xs().text_color(muted).child(
                        platform.map_or_else(String::new, |id| id.description().into_owned()),
                    )),
            )
            .child(div().flex_none().child(controls))
            .into_any_element()
    }

    fn render_menu(&self, plugin: &Plugin, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let plugin = plugin.clone();
        let fetching = self.fetching;
        Button::new(SharedString::from(format!("more-{}", plugin.id())))
            .small()
            .ghost()
            .icon(lucide("ellipsis"))
            .tooltip(t!("player.more"))
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                let id = plugin.id().to_string();
                if let Some(source) = plugin.source.clone() {
                    let (this, plugin) = (this.clone(), plugin.clone());
                    menu = menu.item(
                        PopupMenuItem::new(t!("plugins.update"))
                            .icon(lucide("refresh-cw"))
                            .disabled(fetching)
                            .on_click(move |_, window, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    this.fetch(source.clone(), Some(plugin.clone()), window, cx)
                                });
                            }),
                    );
                }
                {
                    let (this, plugin) = (this.clone(), plugin.clone());
                    menu = menu.item(
                        PopupMenuItem::new(t!("plugins.permissions"))
                            .icon(lucide("info"))
                            .on_click(move |_, window, cx| {
                                let _ = this
                                    .update(cx, |_, cx| show_details(plugin.clone(), window, cx));
                            }),
                    );
                }
                if let (Some(version), PluginOrigin::Installed) =
                    (plugin.replaces.clone(), plugin.origin)
                {
                    let (this, id) = (this.clone(), id.clone());
                    menu = menu.item(
                        PopupMenuItem::new(t!("plugins.use_preinstalled", version = version))
                            .on_click(move |_, _, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    this.state.update(cx, |s, cx| s.restore_plugin(&id, cx))
                                });
                            }),
                    );
                }
                if plugin.removable() {
                    let this = this.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t!("plugins.remove"))
                            .icon(lucide("trash"))
                            .on_click(move |_, window, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    this.confirm_remove(id.clone(), window, cx)
                                });
                            }),
                    );
                }
                menu
            })
    }

    fn pick_lx_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("lx_sources.pick_file").into()),
        });
        let state = self.state.clone();
        cx.spawn_in(window, async move |_, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = state.update(cx, |s, cx| {
                    s.import_lx_source(path.to_string_lossy().into_owned(), cx);
                });
            }
        })
        .detach();
    }

    fn ask_lx_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        const PDONE_ALLINONE: &str =
            "https://raw.githubusercontent.com/pdone/lx-music-source/main/allinone/latest.js";
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(PDONE_ALLINONE));
        let focus = input.clone();
        let state = self.state.clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let state = state.clone();
            let submitted = input.clone();
            let fill_input = input.clone();
            let submit = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                let raw = submitted.read(cx).value().trim().to_string();
                if raw.is_empty() {
                    return;
                }
                window.close_dialog(cx);
                state.update(cx, |s, cx| s.import_lx_source(raw, cx));
            });
            let entered = submit.clone();
            let dialog = dialog.on_ok(move |_, window, cx| {
                entered(window, cx);
                false
            });
            dialog.title(t!("lx_sources.add_url")).w(sz(500.)).child(
                v_flex()
                    .gap_4()
                    .pt_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("lx_sources.url_hint")),
                    )
                    .child(Input::new(&input))
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                Button::new("lx-fill-allinone")
                                    .label(t!("lx_sources.use_allinone"))
                                    .ghost()
                                    .on_click(move |_, window, cx| {
                                        fill_input.update(cx, |s, cx| {
                                            s.set_value(PDONE_ALLINONE, window, cx);
                                        });
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("lx-url-cancel")
                                            .label(t!("common.cancel"))
                                            .outline()
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new("lx-url-ok")
                                            .label(t!("lx_sources.import"))
                                            .primary()
                                            .on_click(move |_, window, cx| submit(window, cx)),
                                    ),
                            ),
                    ),
            )
        });
        focus.update(cx, |input, cx| input.focus(window, cx));
    }

    fn render_lx_source(&self, entry: &LxSourceEntry, cx: &mut Context<Self>) -> AnyElement {
        let id = entry.id.clone();
        let enabled = entry.enabled;
        let platforms = entry.platforms_summary();
        let state_toggle = self.state.clone();
        let state_remove = self.state.clone();
        let id_toggle = id.clone();
        let id_remove = id.clone();

        let mut subtitle_parts = Vec::new();
        if !entry.meta.author.is_empty() {
            subtitle_parts.push(entry.meta.author.clone());
        }
        if !platforms.is_empty() {
            subtitle_parts.push(t!("lx_sources.platforms", list = platforms).into_owned());
        }
        let subtitle = subtitle_parts.join(" · ");

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_3()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(cx.theme().foreground)
                                    .truncate()
                                    .child(entry.meta.name.clone()),
                            )
                            .when(!entry.meta.version.is_empty(), |row| {
                                row.child(
                                    Tag::secondary().small().child(entry.meta.version.clone()),
                                )
                            }),
                    )
                    .when(!subtitle.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .truncate()
                                .child(subtitle),
                        )
                    }),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Switch::new(SharedString::from(format!("lx-toggle-{id}")))
                            .checked(enabled)
                            .on_click(move |checked, _, cx| {
                                state_toggle.update(cx, |s, cx| {
                                    s.set_lx_source_enabled(&id_toggle, *checked, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!("lx-remove-{id}")))
                            .ghost()
                            .small()
                            .icon(lucide("trash"))
                            .tooltip(t!("lx_sources.remove"))
                            .on_click(move |_, _, cx| {
                                state_remove.update(cx, |s, cx| s.remove_lx_source(&id_remove, cx));
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_lx_section(&self, entries: &[LxSourceEntry], cx: &mut Context<Self>) -> AnyElement {
        let this_url = cx.entity().downgrade();
        let this_file = cx.entity().downgrade();
        let actions = h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .px_4()
            .py_3()
            .child(
                Button::new("lx-add-url")
                    .outline()
                    .small()
                    .icon(lucide("external-link"))
                    .label(t!("lx_sources.add_url"))
                    .on_click(move |_, window, cx| {
                        let _ = this_url.update(cx, |this, cx| this.ask_lx_url(window, cx));
                    }),
            )
            .child(
                Button::new("lx-add-file")
                    .outline()
                    .small()
                    .icon(lucide("folder-open"))
                    .label(t!("lx_sources.add_file"))
                    .on_click(move |_, window, cx| {
                        let _ = this_file.update(cx, |this, cx| this.pick_lx_file(window, cx));
                    }),
            )
            .into_any_element();

        let mut rows: Vec<AnyElement> = vec![actions];
        if entries.is_empty() {
            rows.push(
                div()
                    .px_4()
                    .py_3()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("lx_sources.empty"))
                    .into_any_element(),
            );
        } else {
            rows.extend(entries.iter().map(|e| self.render_lx_source(e, cx)));
        }

        let title = t!("lx_sources.title").into_owned();
        let hint = t!("lx_sources.hint").into_owned();
        section_group(&title, Some(&hint), rows_card(rows, cx), cx).into_any_element()
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .child(
                Button::new("add-plugin")
                    .primary()
                    .icon(lucide("plus"))
                    .label(t!("plugins.add"))
                    .loading(self.fetching)
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        let (file, address) = (this.clone(), this.clone());
                        menu.item(
                            PopupMenuItem::new(t!("plugins.add_file"))
                                .icon(lucide("folder-open"))
                                .on_click(move |_, window, cx| {
                                    let _ = file.update(cx, |this, cx| this.pick_file(window, cx));
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t!("plugins.add_address"))
                                .icon(lucide("external-link"))
                                .on_click(move |_, window, cx| {
                                    let _ =
                                        address.update(cx, |this, cx| this.ask_address(window, cx));
                                }),
                        )
                    }),
            )
            .child(
                Button::new("open-plugins")
                    .outline()
                    .icon(lucide("folder-open"))
                    .label(t!("plugins.open_folder"))
                    .on_click(|_, _, cx| cx.open_with_system(&plugins_folder())),
            )
    }
}

fn show_details(plugin: Plugin, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        alert
            .title(plugin_name(plugin.id()))
            .description(
                v_flex()
                    .w_full()
                    .gap_2()
                    .text_sm()
                    .child(t!("plugins.servers_hint").into_owned())
                    .children(
                        plugin.manifest.hosts.iter().map(|host| {
                            div().text_color(cx.theme().foreground).child(host.clone())
                        }),
                    )
                    .when_some(plugin.source.clone(), |d, source| {
                        d.child(format!("{}  {source}", t!("plugins.source")))
                    }),
            )
            .ok_text(t!("common.close"))
    });
}

impl Render for PluginsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.read(cx);
        let (plugins, available, lx_sources) = (
            state.plugins(),
            state.available_plugins(),
            state.lx_sources(),
        );
        let mut groups: Vec<(String, Vec<AnyElement>)> = Vec::new();
        for kind in KINDS {
            let of_kind = plugins.iter().filter(|p| p.manifest.kind == kind);
            let rows = of_kind.map(|p| self.render_plugin(p, cx)).collect();
            groups.push((kind_title(kind), rows));
        }
        let rows = available.iter().map(|m| self.render_available(m, cx));
        groups.push((t!("plugins.available").into_owned(), rows.collect()));
        let actions = self.render_actions(cx).into_any_element();
        let lx_section = self.render_lx_section(&lx_sources, cx);

        v_flex()
            .w_full()
            .min_w_0()
            .gap_7()
            .child(actions)
            .children(
                groups
                    .into_iter()
                    .filter(|(_, rows)| !rows.is_empty())
                    .map(|(title, rows)| section_group(&title, None, rows_card(rows, cx), cx)),
            )
            .child(lx_section)
    }
}
