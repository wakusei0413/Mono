//! Explorer's "Open with" entries and being the default player.

use gpui_kit::*;
use rust_i18n::t;

use super::{AppEvent, AppState};
use crate::file_open;

impl AppState {
    /// Add or remove Mono in Explorer's "Open with" and the default-apps list.
    pub fn set_file_associations(&mut self, enabled: bool, cx: &mut Context<Self>) {
        // Removing the entries also gives the formats back.
        if self.apply_file_types(file_open::set_registered(enabled), cx) {
            self.settings.file_associations = enabled;
            self.settings.default_player = enabled && self.is_default_player();
            self.file_types_changed(cx);
        }
    }

    /// Take over (or give back) the formats Mono plays.
    pub fn set_default_player(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let result = if enabled {
            file_open::claim_defaults()
        } else {
            file_open::release_defaults()
        };
        if self.apply_file_types(result, cx) {
            self.settings.default_player = enabled;
            self.settings.file_associations |= enabled;
            self.file_types_changed(cx);
        }
    }

    /// Whether the entries are really in place: until the first registration
    /// the settings only say what the user will get.
    pub fn has_file_associations(&self) -> bool {
        self.settings.file_associations
            && (file_open::MANAGED_AT_STARTUP || self.settings.default_player_initialized)
    }

    pub fn is_default_player(&self) -> bool {
        self.settings.default_player && self.settings.default_player_initialized
    }

    fn apply_file_types(&mut self, result: Result<(), String>, cx: &mut Context<Self>) -> bool {
        let Err(error) = result else { return true };
        log::warn!("file associations: {error}");
        cx.emit(AppEvent::Error(
            t!("settings.file_associations_failed", error = error).into_owned(),
        ));
        false
    }

    fn file_types_changed(&mut self, cx: &mut Context<Self>) {
        self.settings.default_player_initialized = true;
        self.save_settings();
        self.refresh_default_player(cx);
        cx.notify();
    }

    /// Startup: refresh the entries so they follow a moved executable, and take
    /// over the formats once, on first launch. Later launches never fight
    /// another player for them. Returns `true` when Windows left formats that
    /// the user has to confirm.
    ///
    /// Security software can hold registry writes until its prompt is answered,
    /// so this never runs on the UI thread.
    pub fn init_file_types(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        if !file_open::MANAGED_AT_STARTUP || !self.settings.file_associations {
            return Task::ready(false);
        }
        let claim = !self.settings.default_player_initialized && self.settings.default_player;
        let write = cx.background_executor().spawn(async move {
            if claim {
                file_open::claim_defaults()
            } else {
                file_open::set_registered(true)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = write.await;
            this.update(cx, |this, cx| {
                if !this.apply_file_types(result, cx) || !claim {
                    return false;
                }
                this.file_types_changed(cx);
                !this.not_default_for.is_empty()
            })
            .unwrap_or(false)
        })
    }

    /// Re-read which formats Windows opens elsewhere.
    pub fn refresh_default_player(&mut self, cx: &mut Context<Self>) {
        let formats = if self.is_default_player() {
            file_open::formats_opened_elsewhere()
        } else {
            Vec::new()
        };
        if self.not_default_for != formats {
            self.not_default_for = formats;
            cx.notify();
        }
    }
}
