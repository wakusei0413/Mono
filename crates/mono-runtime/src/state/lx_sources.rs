//! Managing experimental LX Music custom source scripts (`.js`).

use std::path::Path;

pub use mono_lx_source::LxSourceEntry;
use rust_i18n::t;

use super::{AppEvent, AppState, Events};

impl AppState {
    /// Every imported LX Music source script.
    pub fn lx_sources(&self) -> Vec<LxSourceEntry> {
        self.lx_sources.list()
    }

    /// Directory where imported LX Music `.js` scripts are stored.
    pub fn lx_sources_folder(&self) -> &Path {
        self.lx_sources.folder()
    }

    /// Import an LX Music `.js` script from an `http(s)://` URL or local file path.
    pub fn import_lx_source(&mut self, from: String, cx: &mut Events) {
        let manager = self.lx_sources.clone();
        self.io(
            cx,
            async move { manager.import_from(&from).await },
            |_, res, cx| match res {
                Ok(entry) => {
                    cx.emit(AppEvent::Notify(
                        t!("lx_sources.imported", name = entry.meta.name).into_owned(),
                    ));
                    cx.notify();
                }
                Err(e) => {
                    cx.emit(AppEvent::Error(
                        t!("lx_sources.import_failed", error = format!("{e:#}")).into_owned(),
                    ));
                }
            },
        );
    }

    pub fn set_lx_source_enabled(&mut self, id: &str, enabled: bool, cx: &mut Events) {
        if let Err(e) = self.lx_sources.set_enabled(id, enabled) {
            cx.emit(AppEvent::Error(
                t!("lx_sources.change_failed", error = format!("{e:#}")).into_owned(),
            ));
        }
        cx.notify();
    }

    pub fn remove_lx_source(&mut self, id: &str, cx: &mut Events) {
        if let Err(e) = self.lx_sources.remove(id) {
            cx.emit(AppEvent::Error(
                t!("lx_sources.change_failed", error = format!("{e:#}")).into_owned(),
            ));
        } else {
            cx.emit(AppEvent::Notify(t!("lx_sources.removed").into_owned()));
        }
        cx.notify();
    }
}
