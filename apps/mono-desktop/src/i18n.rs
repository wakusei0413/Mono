//! Runtime UI language. Mono ships Simplified Chinese and English.
//!
//! Locale data lives in `locales/*.toml` and is compiled into the binary by
//! `rust-i18n`; switching languages only changes the global locale, so the
//! next frame renders in the new language. `gpui-kit` uses the same global
//! locale for its own components, which is why both setters are called.

use gpui_kit::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Language {
    /// Follow the operating system language.
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[serde(rename = "en")]
    En,
}

impl Language {
    pub const ALL: [Language; 3] = [Language::Auto, Language::ZhCn, Language::En];

    /// Stable key for widget ids and settings storage.
    pub fn key(self) -> &'static str {
        match self {
            Language::Auto => "auto",
            Language::ZhCn => "zh-CN",
            Language::En => "en",
        }
    }

    /// Locale tag handed to `rust-i18n`.
    pub fn tag(self) -> &'static str {
        match self {
            Language::Auto => detect_tag(),
            Language::ZhCn => "zh-CN",
            Language::En => "en",
        }
    }

    /// Apply to Mono and to gpui-kit's built-in component strings.
    pub fn apply(self) {
        let tag = self.tag();
        rust_i18n::set_locale(tag);
        gpui_kit::component::set_locale(tag);
    }

    /// Label shown in the settings selector. Language names stay native so
    /// they are readable even when the current UI language is the other one.
    pub fn label(self) -> SharedString {
        match self {
            Language::Auto => rust_i18n::t!("language.auto").to_string().into(),
            Language::ZhCn => "简体中文".into(),
            Language::En => "English".into(),
        }
    }
}

/// Map a BCP-47-ish locale string to one of Mono's supported languages.
pub fn tag_for_locale(locale: &str) -> &'static str {
    if locale.to_ascii_lowercase().starts_with("zh") {
        "zh-CN"
    } else {
        "en"
    }
}

/// Map the system locale to one of Mono's supported languages.
pub fn detect_tag() -> &'static str {
    sys_locale::get_locale()
        .as_deref()
        .map(tag_for_locale)
        .unwrap_or("en")
}

/// Read the persisted language before the first window is created.
pub fn init_from_settings() {
    let language = mono_core::Database::shared()
        .kv_get::<crate::state::Settings>("settings")
        .map(|settings| settings.language)
        .unwrap_or_default();
    language.apply();
}

#[cfg(test)]
mod tests {
    use super::tag_for_locale;

    #[test]
    fn maps_system_locales() {
        assert_eq!(tag_for_locale("zh-CN"), "zh-CN");
        assert_eq!(tag_for_locale("zh-Hans-CN"), "zh-CN");
        assert_eq!(tag_for_locale("zh-TW"), "zh-CN");
        assert_eq!(tag_for_locale("zh-HK"), "zh-CN");
        assert_eq!(tag_for_locale("en-US"), "en");
        assert_eq!(tag_for_locale("ja-JP"), "en");
        assert_eq!(tag_for_locale(""), "en");
    }
}
