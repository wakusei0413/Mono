//! Appearance, color, typography, and motion preferences stored in `Settings`.

use std::sync::atomic::{AtomicU32, Ordering};

use gpui_kit::component::{Colorize, Theme, ThemeMode};
use gpui_kit::*;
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
}

impl Default for MonoTheme {
    fn default() -> Self {
        Self {
            mode: AppearanceMode::Light,
            accent: DEFAULT_ACCENT.into(),
            radius: 8.0,
            cover_radius: 10.0,
            font_size: 16.0,
            lyric_font_size: 26.0,
            lyric_scroll_stiffness: 0.14,
            scroll_smoothness: 0.045,
            scroll_wheel_distance: 2.0,
            reduce_motion: false,
        }
    }
}

impl Global for MonoTheme {}

impl MonoTheme {
    pub fn get(cx: &App) -> &MonoTheme {
        cx.global::<MonoTheme>()
    }

    pub fn accent(&self) -> Hsla {
        Hsla::parse_hex(&self.accent).unwrap_or_else(|_| Hsla::parse_hex(DEFAULT_ACCENT).unwrap())
    }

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

fn accent_foreground(accent: Hsla) -> Hsla {
    let rgba = Rgba::from(accent);
    let luma = 0.299 * rgba.r + 0.587 * rgba.g + 0.114 * rgba.b;
    if luma > 0.72 {
        rgb(0x18181b).into()
    } else {
        white()
    }
}

/// Apply `t` to GPUI Kit's global theme and Mono's global `MonoTheme`.
pub fn apply(t: &MonoTheme, window: Option<&mut Window>, cx: &mut App) {
    let mode = match t.mode {
        AppearanceMode::Dark => ThemeMode::Dark,
        AppearanceMode::Light => ThemeMode::Light,
    };
    let accent = t.accent();
    let accent_fg = accent_foreground(accent);
    let scale = ui_scale();
    cx.set_global(t.clone());
    // One switch for every animation source: GPUI's element animations and
    // springs, plus Mono's own clock-driven tweens / scroll smoothers.
    cx.set_reduce_motion(t.reduce_motion);
    crate::ui::motion::set_reduced_motion(t.reduce_motion);
    Theme::change(mode, window, cx);
    Theme::update(cx, |theme| {
        theme.radius = px(t.radius * scale);
        theme.radius_lg = px(t.radius * 1.5 * scale);
        theme.font_size = px(t.font_size * scale);
        theme.primary = accent;
        theme.primary_hover = accent.lighten(0.08);
        theme.primary_active = accent.darken(0.08);
        theme.ring = accent;
        theme.slider_bar = accent;
        theme.slider_thumb = accent;
        theme.progress_bar = accent;
        theme.sidebar_primary = accent;
        theme.button_primary = accent;
        theme.button_primary_hover = accent.lighten(0.08);
        theme.button_primary_active = accent.darken(0.08);
        theme.button_primary_foreground = accent_fg;
        theme.primary_foreground = accent_fg;
        theme.switch = accent;
    });
}

/// One-time import of a legacy `%APPDATA%\Mono\theme.toml` into SQLite settings.
pub fn migrate_legacy_theme_file(
    db: &mono_core::Database,
    settings: &mut crate::state::Settings,
) -> bool {
    let path = mono_core::storage::data_dir().join("theme.toml");
    if !path.exists() {
        return false;
    }
    let already_has_theme = db
        .kv_get::<serde_json::Value>(crate::state::SETTINGS_KV_KEY)
        .is_some_and(|v| v.get("theme").is_some());
    if already_has_theme {
        return false;
    }
    let migrated = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| toml::from_str::<MonoTheme>(&s).ok());
    if let Some(theme) = migrated {
        settings.theme = theme;
        let _ = db.kv_set(crate::state::SETTINGS_KV_KEY, settings);
        let backup = path.with_extension("toml.migrated");
        if !backup.exists() {
            let _ = std::fs::rename(&path, &backup);
        }
        log::info!("migrated legacy theme.toml into SQLite settings");
        return true;
    }
    false
}

/// Current UI zoom factor. Owned here (not in the UI layer) so the state
/// controller can update it without depending on any view module.
static UI_SCALE: AtomicU32 = AtomicU32::new(0x3f80_0000); // 1.0f32

pub fn set_ui_scale(scale: f32) {
    UI_SCALE.store(scale.to_bits(), Ordering::Relaxed);
}

pub fn ui_scale() -> f32 {
    f32::from_bits(UI_SCALE.load(Ordering::Relaxed))
}

/// Load persisted theme settings before the first window opens.
pub fn init(cx: &mut App) {
    let db = mono_core::Database::shared();
    let mut settings: crate::state::Settings =
        db.kv_get(crate::state::SETTINGS_KV_KEY).unwrap_or_default();
    migrate_legacy_theme_file(&db, &mut settings);
    set_ui_scale(settings.ui_scale.clamp(0.8, 1.6) * crate::state::UI_BASE);
    apply(&settings.theme, None, cx);
}

#[cfg(test)]
mod tests {
    use super::{AppearanceMode, DEFAULT_ACCENT, MonoTheme};

    #[test]
    fn default_theme_is_stable() {
        let def = MonoTheme::default();
        assert_eq!(def.clone(), def);
    }

    #[test]
    fn legacy_theme_values_use_developer_defaults() {
        let t = MonoTheme {
            mode: AppearanceMode::Dark,
            accent: "not-a-color".into(),
            radius: 99.0,
            cover_radius: -5.0,
            font_size: 4.0,
            lyric_font_size: 100.0,
            lyric_scroll_stiffness: 2.0,
            scroll_smoothness: 0.001,
            scroll_wheel_distance: 10.0,
            reduce_motion: true,
        }
        .sanitized();
        assert_eq!(t.accent, DEFAULT_ACCENT);
        let defaults = MonoTheme::default();
        assert_eq!(t.radius, defaults.radius);
        assert_eq!(t.cover_radius, defaults.cover_radius);
        assert_eq!(t.font_size, defaults.font_size);
        assert_eq!(t.lyric_font_size, defaults.lyric_font_size);
        assert_eq!(t.lyric_scroll_stiffness, defaults.lyric_scroll_stiffness);
        assert_eq!(t.scroll_smoothness, defaults.scroll_smoothness);
        assert_eq!(t.scroll_wheel_distance, defaults.scroll_wheel_distance);
        assert!(t.reduce_motion);
        assert_ne!(t, MonoTheme::default());
    }

    #[test]
    fn parses_legacy_toml_format() {
        let legacy = r##"
mode = "dark"
accent = "#3B82F6"
radius = 6
cover_radius = 12
font_size = 15
lyric_font_size = 28
lyric_scroll_stiffness = 0.2
scroll_smoothness = 0.06
scroll_wheel_distance = 1.5
"##;
        let parsed = toml::from_str::<MonoTheme>(legacy).expect("parse legacy toml");
        assert_eq!(parsed.mode, AppearanceMode::Dark);
        let defaults = MonoTheme::default();
        assert_eq!(parsed.accent, DEFAULT_ACCENT);
        assert_eq!(parsed.radius, defaults.radius);
        assert_eq!(parsed.cover_radius, defaults.cover_radius);
        assert_eq!(parsed.font_size, defaults.font_size);
        assert_eq!(parsed.lyric_font_size, defaults.lyric_font_size);
        assert_eq!(
            parsed.lyric_scroll_stiffness,
            defaults.lyric_scroll_stiffness
        );
        assert_eq!(parsed.scroll_smoothness, defaults.scroll_smoothness);
        assert_eq!(parsed.scroll_wheel_distance, defaults.scroll_wheel_distance);
    }
}
