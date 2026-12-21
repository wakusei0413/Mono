use serde::{Deserialize, Serialize};
pub const DEFAULT_ACCENT: &str = "#fa2d48";

/// Light or dark appearance mode. Legacy `system` values map to light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    #[default]
    #[serde(alias = "system")]
    Light,
    Dark,
}

impl AppearanceMode {
    pub fn key(self) -> &'static str {
        match self {
            AppearanceMode::Light => "light",
            AppearanceMode::Dark => "dark",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonoTheme {
    /// Appearance mode: light or dark.
    pub mode: AppearanceMode,
    /// Brand accent color as `#rrggbb`, e.g. `"#fa2d48"`.
    #[serde(skip)]
    pub accent: String,
    /// Corner radius for controls (px).
    #[serde(skip)]
    pub radius: f32,
    /// Corner radius for covers and cards (px).
    #[serde(skip)]
    pub cover_radius: f32,
    /// Base font size (px, multiplied by the UI scale).
    #[serde(skip)]
    pub font_size: f32,
    /// Lyrics page: font size of the active line (px).
    #[serde(skip)]
    pub lyric_font_size: f32,
    /// Lyrics page: scroll spring factor per frame (0.04..=0.40, higher is snappier).
    #[serde(skip)]
    pub lyric_scroll_stiffness: f32,
    /// Mouse-wheel glide time constant in seconds (0 disables smoothing).
    #[serde(skip)]
    pub scroll_smoothness: f32,
    /// Mouse-wheel distance per notch, relative to the system setting.
    #[serde(skip)]
    pub scroll_wheel_distance: f32,
    /// Accessibility: replace non-essential motion with its end state.
    /// Mirrored into GPUI's own `App::reduce_motion` and Mono's frame-driven
    /// tweens/springs so *all* animations honour the same switch.
    pub reduce_motion: bool,
    /// Enable GPU-accelerated advanced visual effects (3D crystal cover & desktop window backdrop blur).
    pub advanced_visual_effects: bool,
}

impl Default for MonoTheme {
    fn default() -> Self {
        let tokens = mono_contract::tokens::shared();
        Self {
            mode: AppearanceMode::Light,
            accent: tokens.brand.accent.clone(),
            radius: tokens.radius.control_px,
            cover_radius: tokens.radius.cover_px,
            font_size: tokens.typography.base_font_size_px,
            lyric_font_size: tokens.typography.lyric_font_size_px,
            lyric_scroll_stiffness: tokens.motion.lyric_scroll_stiffness,
            scroll_smoothness: tokens.motion.scroll_smoothness_secs,
            scroll_wheel_distance: tokens.motion.scroll_wheel_distance,
            reduce_motion: false,
            advanced_visual_effects: true,
        }
    }
}

impl MonoTheme {
    pub fn sanitized(mut self) -> Self {
        let defaults = Self::default();
        self.accent = defaults.accent;
        self.radius = defaults.radius;
        self.cover_radius = defaults.cover_radius;
        self.font_size = defaults.font_size;
        self.lyric_font_size = defaults.lyric_font_size;
        self.lyric_scroll_stiffness = defaults.lyric_scroll_stiffness;
        self.scroll_smoothness = defaults.scroll_smoothness;
        self.scroll_wheel_distance = defaults.scroll_wheel_distance;
        self
    }
}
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

    /// Select the language used by the runtime.
    pub fn apply(self) {
        let tag = self.tag();
        rust_i18n::set_locale(tag);
    }

    /// Label shown in the settings selector. Language names stay native so
    /// they are readable even when the current UI language is the other one.
    pub fn label(self) -> String {
        match self {
            Language::Auto => rust_i18n::t!("language.auto").to_string(),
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
pub const APP_VERSION: &str = match option_env!("MONO_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Stable,
    Nightly,
}

impl Default for UpdateChannel {
    fn default() -> Self {
        Self::for_current_build()
    }
}

impl<'de> Deserialize<'de> for UpdateChannel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => UpdateChannel::Stable,
            "nightly" | "beta" => UpdateChannel::Nightly,
            // Migrate legacy `"auto"` (or any unknown value) to the current build's track.
            _ => UpdateChannel::for_current_build(),
        })
    }
}

impl UpdateChannel {
    pub const ALL: [UpdateChannel; 2] = [UpdateChannel::Stable, UpdateChannel::Nightly];

    pub fn for_current_build() -> Self {
        if is_unversioned_local_build() || infer_track_from_version(APP_VERSION) == "nightly" {
            UpdateChannel::Nightly
        } else {
            UpdateChannel::Stable
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            UpdateChannel::Stable => "stable",
            UpdateChannel::Nightly => "nightly",
        }
    }

    /// Track suffix used in Velopack channel names (`<os>-<arch>-<track>`).
    pub fn track_suffix(self) -> &'static str {
        match self {
            UpdateChannel::Stable => "stable",
            UpdateChannel::Nightly => "nightly",
        }
    }
}

pub fn infer_track_from_version(ver: &str) -> &'static str {
    let core = ver
        .trim()
        .trim_start_matches(['v', 'V'])
        .split('+')
        .next()
        .unwrap_or("");
    if let Some((_, pre)) = core.split_once('-')
        && !pre.trim().is_empty()
    {
        "nightly"
    } else {
        "stable"
    }
}

/// Extract a human-friendly track name (`"stable"` or `"nightly"`)
/// from a full Velopack channel like `"win-x64-nightly"`.
fn is_unversioned_local_build() -> bool {
    option_env!("MONO_VERSION").is_none_or(|v| v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::infer_track_from_version;

    #[test]
    fn infers_two_tracks_from_semver_prerelease() {
        assert_eq!(infer_track_from_version("0.0.3"), "stable");
        assert_eq!(infer_track_from_version("v0.0.3+build.1"), "stable");
        assert_eq!(infer_track_from_version("0.0.3-nightly.1"), "nightly");
        assert_eq!(infer_track_from_version("0.0.3-beta.1"), "nightly");
        assert_eq!(infer_track_from_version("0.0.3-rc.1"), "nightly");
        assert_eq!(infer_track_from_version("0.0.3-alpha.1"), "nightly");
    }
}
