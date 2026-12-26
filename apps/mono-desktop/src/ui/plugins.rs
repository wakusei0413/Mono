//! The plugin manager, a window of its own: add, update, switch and delete
//! plugins. It lists plugins by what they are for and knows nothing else about
//! the kinds, so a new kind only needs a heading here.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Sizable as _, StyledExt as _, TitleBar, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::ProviderId;
use mono_runtime::state::plugins::{Candidate, Plugin, PluginKind, PluginOrigin, fetch_plugin};
use rust_i18n::t;

use crate::state::{AppEvent, AppState};

use super::ClosePlugins;
use super::widgets::{lucide, mono_logo, provider_icon, sz};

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

pub(super) struct PluginsWindow {
    state: Entity<AppState>,
    image_cache: Entity<crate::image_cache::LruImageCache>,
    focus: FocusHandle,
    smooth_scroll: crate::smooth_scroll::SmoothScroll,
    /// A plugin is being downloaded or tried out.
    fetching: bool,
    _touch: Option<crate::touch::WindowsTouch>,
    _subscriptions: Vec<Subscription>,
}

impl PluginsWindow {
    pub(super) fn new(
        state: Entity<AppState>,
        image_cache: Entity<crate::image_cache::LruImageCache>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.set_window_title(&format!("{} - Mono", t!("plugins.title")));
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
                        window.set_window_title(&format!("{} - Mono", t!("plugins.title")));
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
            fetching: false,
            _touch: crate::touch::WindowsTouch::install(window, cx),
            _subscriptions: subscriptions,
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
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("https://…/plugin.wasm"));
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
        let locale = rust_i18n::locale();
        let texts = &manifest.platform.name;
        let name = texts.get(&*locale).or_else(|| texts.get("en"));
        let title = t!("plugins.install_title", name = name.unwrap_or(id)).into_owned();
        let takes_over = ProviderId::from_key(id).is_some_and(|id| !s.profiles(id).is_empty());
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
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (state, id) = (state.clone(), id.clone());
            alert
                .title(t!("plugins.remove_title", name = plugin_name(&id)).into_owned())
                .description(t!("plugins.remove_hint"))
                .confirm()
                .ok_text(t!("plugins.remove"))
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    state.update(cx, |s, cx| s.remove_plugin(&id, cx));
                    true
                })
        });
    }

    fn render_plugin(&self, plugin: &Plugin, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let id = plugin.id().to_string();
        let platform = ProviderId::from_key(&id);
        let starting = self.state.read(cx).is_starting(&id);
        let on = plugin.active();
        let origin = match plugin.origin {
            PluginOrigin::Bundled => t!("plugins.origin_bundled"),
            PluginOrigin::Installed => t!("plugins.origin_installed"),
            PluginOrigin::Development => t!("plugins.origin_development"),
        };
        let state = self.state.clone();

        let controls = if plugin.removed {
            let id = id.clone();
            Button::new(SharedString::from(format!("restore-{id}")))
                .small()
                .outline()
                .icon(lucide("plus"))
                .label(t!("plugins.add_back"))
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.restore_plugin(&id, cx)))
                .into_any_element()
        } else {
            let toggled = id.clone();
            h_flex()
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
                .child(self.render_menu(plugin, cx))
                .into_any_element()
        };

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
                            .child(div().truncate().font_medium().child(plugin_name(&id)))
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(plugin.manifest.version.clone()),
                            )
                            .child(Tag::secondary().small().child(origin.into_owned())),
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
                        PopupMenuItem::new(t!("plugins.use_bundled", version = version)).on_click(
                            move |_, _, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    this.state.update(cx, |s, cx| s.restore_plugin(&id, cx))
                                });
                            },
                        ),
                    );
                }
                if plugin.origin != PluginOrigin::Development {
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

    fn render_group(
        &self,
        title: String,
        plugins: Vec<&Plugin>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if plugins.is_empty() {
            return None;
        }
        let rows: Vec<_> = plugins.iter().map(|p| self.render_plugin(p, cx)).collect();
        let theme = cx.theme();
        let border = theme.border;
        let card = v_flex()
            .w_full()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(border)
            .overflow_hidden()
            .children(rows.into_iter().enumerate().map(|(i, row)| {
                div()
                    .w_full()
                    .when(i > 0, |d| d.border_t_1().border_color(border.opacity(0.7)))
                    .child(row)
            }));
        let group = v_flex()
            .w_full()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .child(card);
        Some(group.into_any_element())
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        h_flex()
            .w_full()
            .gap_4()
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_xl().font_bold().child(t!("plugins.title")))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("plugins.hint")),
                    ),
            )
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

impl Focusable for PluginsWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PluginsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);
        super::widgets::set_device_scale(window.scale_factor());

        let plugins = self.state.read(cx).plugins();
        let mut groups = Vec::new();
        for kind in KINDS {
            let of_kind = plugins
                .iter()
                .filter(|p| p.manifest.kind == kind && !p.removed)
                .collect();
            groups.extend(self.render_group(kind_title(kind), of_kind, cx));
        }
        let removed = plugins.iter().filter(|p| p.removed).collect();
        groups.extend(self.render_group(t!("plugins.removed").into_owned(), removed, cx));
        let header = self.render_header(cx).into_any_element();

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
                        .child(t!("plugins.title")),
                ),
            );

        v_flex()
            .image_cache(self.image_cache.clone())
            .id("mono-plugins-window")
            .key_context("PluginsWindow")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &ClosePlugins, window, _| {
                window.remove_window();
            }))
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.smooth_scroll.interceptor())
            .child(title_bar)
            .child(
                div()
                    .id("plugins-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(sz(680.))
                            .mx_auto()
                            .px_7()
                            .py_7()
                            .gap_6()
                            .child(header)
                            .children(groups),
                    ),
            )
    }
}
