//! Runtime UI language. Mono ships Simplified Chinese and English.
//!
//! Locale data lives in `locales/*.toml` and is compiled into the binary by
//! `rust-i18n`; switching languages only changes the global locale, so the
//! next frame renders in the new language. `gpui-kit` uses the same global
//! locale for its own components, which is why both setters are called.

pub use mono_runtime::preferences::Language;
#[cfg(test)]
use mono_runtime::preferences::tag_for_locale;

/// Read the persisted language before the first window is created.
pub fn init_from_settings() {
    let language = mono_core::Database::shared()
        .kv_get::<crate::state::Settings>("settings")
        .map(|settings| settings.language)
        .unwrap_or_default();
    language.apply();
    gpui_kit::component::set_locale(language.tag());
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
