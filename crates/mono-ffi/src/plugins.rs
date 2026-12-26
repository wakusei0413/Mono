//! The plugin manager of the phone, see `state/plugins.rs` of the runtime.

use mono_core::ProviderId;
use mono_runtime::state::Events;
use mono_runtime::state::plugins::{self, Candidate, Manifest, Plugin};

use crate::{Message, MonoCore, Session};

/// The plugin files inside the app.
#[uniffi::export(with_foreign)]
pub trait PluginPackages: Send + Sync {
    /// `None` when there is no such file.
    fn read(&self, name: String) -> Option<Vec<u8>>;
}

/// What a plugin is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PluginKind {
    Provider,
    /// Needs a newer Mono.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PluginOrigin {
    Preinstalled,
    Installed,
    Development,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub kind: PluginKind,
    pub origin: PluginOrigin,
    pub enabled: bool,
    /// Whether this Mono can run it.
    pub supported: bool,
    pub starting: bool,
    pub removable: bool,
    /// The only servers it can reach.
    pub hosts: Vec<String>,
    /// The address it was installed from, and is updated from.
    pub source: Option<String>,
    /// Version of the preinstalled plugin that it replaced.
    pub replaces: Option<String>,
    /// The logo as a one-coloured SVG, and `#rrggbb`.
    pub icon: String,
    pub color: String,
}

/// A plugin that comes with the app and isn't installed.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginOffer {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub icon: String,
    pub color: String,
}

/// What came of [`MonoCore::find_plugin`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PluginSearch {
    Idle,
    Busy,
    /// It works; ask before [`MonoCore::install_plugin`].
    Found {
        name: String,
        version: String,
        /// Version of the plugin it would replace.
        current: Option<String>,
        source: Option<String>,
        hosts: Vec<String>,
        /// It could use an account that is signed in.
        takes_over: bool,
    },
    UpToDate {
        version: String,
    },
    /// The address of a plugin offers another one now.
    OtherPlugin,
    Failed {
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginsState {
    pub plugins: Vec<PluginItem>,
    pub available: Vec<PluginOffer>,
    pub search: PluginSearch,
}

pub(crate) struct Manager {
    search: PluginSearch,
    found: Option<Candidate>,
    sent: Option<PluginsState>,
}

impl Default for Manager {
    fn default() -> Self {
        Self {
            search: PluginSearch::Idle,
            found: None,
            sent: None,
        }
    }
}

#[uniffi::export]
impl MonoCore {
    pub fn set_plugin_enabled(&self, id: String, on: bool) {
        self.run(move |s, cx| s.app.set_plugin_enabled(&id, on, cx));
    }

    /// Delete a plugin; the accounts saved for it only go `with_data`.
    pub fn remove_plugin(&self, id: String, with_data: bool) {
        self.run(move |s, cx| s.app.remove_plugin(&id, with_data, cx));
    }

    /// Install a plugin that comes with the app, in place of what is there.
    pub fn restore_plugin(&self, id: String) {
        self.run(move |s, cx| s.app.restore_plugin(&id, cx));
    }

    /// Read a plugin from a file or an `https://` address and try it out.
    /// `update_of` is the plugin it should be a new version of.
    pub fn find_plugin(&self, from: String, update_of: Option<String>) {
        self.run(move |s, _| {
            if s.plugins.search == PluginSearch::Busy {
                return;
            }
            s.plugins.search = PluginSearch::Busy;
            s.plugins.found = None;
            s.publish_plugins();
            let tx = s.tx.clone();
            mono_runtime::runtime::handle().spawn(async move {
                let found = plugins::fetch_plugin(from).await;
                let done = move |s: &mut Session, _: &mut Events| {
                    s.plugin_found(found, update_of.as_deref());
                    s.publish_plugins();
                };
                let _ = tx.send(Message::Run(Box::new(done)));
            });
        });
    }

    /// The outcome of `find_plugin` was shown; what was found stays ready for
    /// `install_plugin`.
    pub fn plugin_search_seen(&self) {
        self.run(|s, _| {
            if s.plugins.search != PluginSearch::Busy {
                s.plugins.search = PluginSearch::Idle;
                s.publish_plugins();
            }
        });
    }

    /// Install what `find_plugin` found last.
    pub fn install_plugin(&self) {
        self.run(|s, cx| {
            if let Some(found) = s.plugins.found.take() {
                s.app.install_plugin(found, cx);
            }
        });
    }
}

impl Session {
    fn plugin_found(&mut self, found: anyhow::Result<Candidate>, update_of: Option<&str>) {
        let new = match found {
            Ok(new) => new,
            Err(e) => {
                let error = format!("{e:#}");
                self.plugins.search = PluginSearch::Failed { error };
                return;
            }
        };
        let id = &new.manifest.platform.id;
        let old = self.app.plugins().into_iter().find(|p| p.id() == id);
        self.plugins.search = if update_of.is_some_and(|of| of != id) {
            PluginSearch::OtherPlugin
        } else if update_of.is_some() && old.as_ref().is_some_and(|p| p.manifest == new.manifest) {
            PluginSearch::UpToDate {
                version: new.manifest.version,
            }
        } else {
            let signed_in = |id| self.app.has_saved_accounts(id);
            let search = PluginSearch::Found {
                name: new.name(),
                version: new.manifest.version.clone(),
                current: old.map(|p| p.manifest.version),
                source: new.source.clone(),
                hosts: new.manifest.hosts.clone(),
                takes_over: ProviderId::from_key(id).is_some_and(signed_in),
            };
            self.plugins.found = Some(new);
            search
        };
    }

    pub(crate) fn publish_plugins(&mut self) {
        let plugins = self.app.plugins().into_iter();
        let now = PluginsState {
            plugins: plugins.map(|p| self.plugin_item(p)).collect(),
            available: self
                .app
                .available_plugins()
                .into_iter()
                .map(offer)
                .collect(),
            search: self.plugins.search.clone(),
        };
        if self.plugins.sent.as_ref() != Some(&now) {
            self.listener.on_plugins(now.clone());
            self.plugins.sent = Some(now);
        }
    }

    fn plugin_item(&self, plugin: Plugin) -> PluginItem {
        let supported = plugin.supported();
        let removable = plugin.removable();
        let starting = self.app.is_starting(plugin.id());
        let kind = match plugin.manifest.kind {
            plugins::PluginKind::Provider => PluginKind::Provider,
            plugins::PluginKind::Unknown => PluginKind::Unknown,
        };
        let hosts = plugin.manifest.hosts.clone();
        let shown = offer(plugin.manifest);
        PluginItem {
            id: shown.id,
            name: shown.name,
            description: shown.description,
            version: shown.version,
            kind,
            origin: match plugin.origin {
                plugins::PluginOrigin::Preinstalled => PluginOrigin::Preinstalled,
                plugins::PluginOrigin::Installed => PluginOrigin::Installed,
                plugins::PluginOrigin::Development => PluginOrigin::Development,
            },
            enabled: plugin.enabled,
            supported,
            starting,
            removable,
            hosts,
            source: plugin.source,
            replaces: plugin.replaces,
            icon: shown.icon,
            color: shown.color,
        }
    }
}

fn offer(manifest: Manifest) -> PluginOffer {
    let platform = manifest.platform;
    PluginOffer {
        name: platform.localized_name().into(),
        description: platform.localized_description().into(),
        id: platform.id,
        version: manifest.version,
        icon: platform.icon,
        color: platform.color,
    }
}
