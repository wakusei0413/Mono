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
    pub fn init_file_types(&mut self, cx: &mut Context<Self>) -> bool {
        if !file_open::MANAGED_AT_STARTUP {
            return false;
        }
        let first = !self.settings.default_player_initialized;
        if first && self.settings.default_player && self.settings.file_associations {
            self.set_default_player(true, cx);
            return !self.not_default_for.is_empty();
        }
        if self.settings.file_associations {
            self.apply_file_types(file_open::set_registered(true), cx);
        }
        false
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
