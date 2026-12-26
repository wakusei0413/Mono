//! Managing plugins while the app runs: what a plugin provides is taken out of
//! the app before the plugin changes and put back in afterwards.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use mono_core::{ProviderId, storage};
use mono_plugin::http::{Http, Request};
pub use mono_plugin_host::{
    Entry as Plugin, Kind as PluginKind, Manifest, Origin as PluginOrigin, Packages,
    folder as plugins_folder, setup,
};
use rust_i18n::t;

use super::{
    Account, AppEvent, AppState, Events, LoadKind, Route, load_account, profiles::Profiles,
    retain_enabled_sources, session_file,
};
use crate::runtime;

/// A plugin that was read and tried out, but not installed yet.
#[derive(Clone)]
pub struct Candidate {
    pub manifest: Manifest,
    /// The address it came from.
    pub source: Option<String>,
    wasm: Vec<u8>,
}

impl Candidate {
    /// In the current language.
    pub fn name(&self) -> String {
        self.manifest.platform.localized_name().into()
    }
}

/// Read a plugin from a file or an `https://` address and see if it works.
pub async fn fetch_plugin(from: String) -> Result<Candidate> {
    let task = runtime::handle().spawn(async move {
        let remote = from.contains("://");
        let wasm = if remote {
            download(&from).await?
        } else {
            let size = tokio::fs::metadata(&from).await?.len();
            if size > mono_plugin_host::MAX_SIZE as u64 {
                bail!("the file is too large");
            }
            tokio::fs::read(&from).await?
        };
        tokio::task::spawn_blocking(move || {
            Ok(Candidate {
                manifest: mono_plugin_host::try_out(&wasm)?,
                source: remote.then_some(from),
                wasm,
            })
        })
        .await?
    });
    task.await?
}

async fn download(url: &str) -> Result<Vec<u8>> {
    // Plain HTTP could be swapped on the way, redirects included.
    let http = Http::guarded(|url| url.scheme() == "https");
    let request = Request::get(url).limit(mono_plugin_host::MAX_SIZE);
    let response = http.send(request).await?.checked()?;
    Ok(response.body)
}

/// Starts of platforms under way; only the latest one of each counts.
pub(super) type Starting = HashMap<ProviderId, u64>;

impl AppState {
    /// Every installed plugin.
    pub fn plugins(&self) -> Vec<Plugin> {
        mono_plugin_host::list()
    }

    /// Plugins that come with the app and aren't installed.
    pub fn available_plugins(&self) -> Vec<Manifest> {
        mono_plugin_host::available()
    }

    /// Whether a platform's plugin is still being started.
    pub fn is_starting(&self, id: &str) -> bool {
        ProviderId::from_key(id).is_some_and(|id| self.starting.contains_key(&id))
    }

    pub fn install_plugin(&mut self, new: Candidate, cx: &mut Events) {
        let id = new.manifest.platform.id.clone();
        let done = move || {
            mono_plugin_host::install(&new.wasm, new.source)?;
            Ok(())
        };
        if self.change_plugin(&id, done, cx) {
            let name = ProviderId::from_key(&id).map_or(id.into(), ProviderId::name);
            cx.emit(AppEvent::Notify(
                t!("plugins.installed", name = name).into_owned(),
            ));
        }
    }

    pub fn set_plugin_enabled(&mut self, id: &str, enabled: bool, cx: &mut Events) {
        self.change_plugin(id, || mono_plugin_host::set_enabled(id, enabled), cx);
    }

    /// Whether accounts are saved for a platform, also while it has no plugin.
    pub fn has_saved_accounts(&self, id: ProviderId) -> bool {
        match self.profiles.get(&id) {
            Some(list) => !list.entries.is_empty(),
            None => Profiles::load(id, &self.db, &session_file(id))
                .map_or(true, |list| !list.entries.is_empty()),
        }
    }

    /// Delete a plugin. Its accounts stay for when it is installed again,
    /// unless `with_data`. The library's own data (playlists made in Mono,
    /// history) always stays.
    pub fn remove_plugin(&mut self, id: &str, with_data: bool, cx: &mut Events) {
        if self.change_plugin(id, || mono_plugin_host::remove(id), cx)
            && with_data
            && let Some(id) = ProviderId::from_key(id)
        {
            self.clear_library_cache(id);
            storage::remove(&Profiles::path(id));
            storage::remove(&session_file(id));
        }
    }

    /// Install a plugin that comes with the app, in place of what is there.
    pub fn restore_plugin(&mut self, id: &str, cx: &mut Events) {
        self.change_plugin(id, || mono_plugin_host::restore(id), cx);
    }

    /// Take over what the user did in the plugin folder.
    pub(super) fn sync_plugins(&mut self, cx: &mut Events) {
        self.flush_updated_sessions();
        let synced = mono_plugin_host::sync();
        for (file, error) in synced.refused {
            let error = format!("{error:#}");
            cx.emit(AppEvent::Error(
                t!("plugins.file_refused", file = file, error = error).into_owned(),
            ));
        }
        if synced.added.is_empty() && synced.removed.is_empty() {
            return;
        }
        crate::online::refresh();
        let added = synced.added.into_iter().map(|id| (id, true));
        for (id, added) in added.chain(synced.removed.into_iter().map(|id| (id, false))) {
            self.follow_plugin(&id, cx);
            let name = ProviderId::from_key(&id).map_or(id.into(), ProviderId::name);
            let text = match added {
                true => t!("plugins.installed", name = name),
                false => t!("plugins.removed", name = name),
            };
            cx.emit(AppEvent::Notify(text.into_owned()));
        }
        cx.notify();
    }

    /// Restart the platform of a plugin that changed, or take it out.
    fn follow_plugin(&mut self, id: &str, cx: &mut Events) {
        if let Some(id) = ProviderId::from_key(id) {
            self.detach_platform(id, cx);
            if id.enabled() {
                self.attach_platform(id, cx);
            }
        }
    }

    /// Returns whether it worked; if not, everything is as before.
    fn change_plugin(
        &mut self,
        id: &str,
        change: impl FnOnce() -> Result<()>,
        cx: &mut Events,
    ) -> bool {
        // Renewed credentials would otherwise be lost with the old client.
        self.flush_updated_sessions();
        let result = change();
        if let Err(e) = &result {
            cx.emit(AppEvent::Error(
                t!("plugins.change_failed", error = format!("{e:#}")).into_owned(),
            ));
        } else {
            crate::online::refresh();
            self.follow_plugin(id, cx);
        }
        cx.notify();
        result.is_ok()
    }

    /// Start a platform's plugin in the background and add it to the app.
    fn attach_platform(&mut self, id: ProviderId, cx: &mut Events) {
        self.starts += 1;
        let start = self.starts;
        self.starting.insert(id, start);
        let client = async move {
            tokio::task::spawn_blocking(move || crate::online::client(id))
                .await?
                .context("see the log")
        };
        self.io(cx, client, move |this, client, cx| {
            if this.starting.get(&id) != Some(&start) {
                return;
            }
            this.starting.remove(&id);
            let client = match client {
                Ok(client) => client,
                Err(e) => {
                    let text = t!("plugins.start_failed", name = id.name(), error = e);
                    return cx.emit(AppEvent::Error(text.into_owned()));
                }
            };
            let mut account = Account::new(client);
            if let Some(list) = load_account(&this.db, id, &mut account) {
                this.profiles.insert(id, list);
            }
            let restore = account.provider.is_logged_in();
            this.accounts.insert(id, account);
            this.follow_platforms(cx);
            if restore {
                this.restore_account(id, cx);
            }
        });
    }

    /// Take a platform out of the app: its account, pages and queued tracks.
    pub(super) fn detach_platform(&mut self, id: ProviderId, cx: &mut Events) {
        self.starting.remove(&id);
        if self.accounts.remove(&id).is_none() {
            return;
        }
        self.profiles.remove(&id);
        // Signed in and cached as before, should it come back.
        self.close_library(id, cx);
        self.charts.lists.remove(&id);
        self.charts.lists_loaded_at.remove(&id);
        self.charts.selected.remove(&id);
        self.charts.details.retain(|(p, _), _| *p != id);
        self.charts.loaded_at.retain(|(p, _), _| *p != id);
        // `close_library` keeps pages that work without an account.
        let gone = |r: &Route| matches!(r, Route::Album(p, _) | Route::Artist(p, _) if *p == id);
        self.pages.back_stack.retain(|r| !gone(r));
        if gone(&self.route) {
            self.route = Route::Home;
            cx.emit(AppEvent::Navigated);
        }
        if self.radio.as_ref().is_some_and(|r| r.provider == id) {
            self.radio = None;
        }
        // A plugin that is only replaced keeps its tracks.
        if !id.enabled() && self.queue.tracks().iter().any(|t| t.key.provider == id) {
            self.drop_queued_tracks(cx);
        }
        self.follow_platforms(cx);
    }

    fn drop_queued_tracks(&mut self, cx: &mut Events) {
        self.record_playing_position();
        if retain_enabled_sources(&mut self.queue) {
            self.clear_prefetch();
        } else {
            self.stop_playback();
            if self.queue.current().is_some() {
                self.load_current(Duration::ZERO, false, LoadKind::Fresh, cx);
            }
        }
        self.save_playback_queue();
    }

    /// Point what follows a platform to one that exists.
    fn follow_platforms(&mut self, cx: &mut Events) {
        let primary = self.primary();
        if self.search_all || !self.accounts.contains_key(&self.search_provider) {
            self.search_provider = primary;
        }
        if !self.accounts.contains_key(&self.chart_provider) {
            self.chart_provider = primary;
        }
        self.search.reset();
        self.ensure_home(cx);
        cx.notify();
    }
}
