//! Appearance, color, typography, and motion preferences stored in `Settings`.

use std::sync::atomic::{AtomicU32, Ordering};

use gpui_kit::component::{Colorize, Theme, ThemeMode};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

/// Preset brand accent colors shown as quick-pick swatches in Settings.
pub const ACCENT_PRESETS: [&str; 8] = [
    "#fa2d48", // Mono Red (default)
    "#f97316", // Coral Orange
    "#eab308", // Amber
    "#10b981", // Emerald
    "#06b6d4", // Cyan
    "#3b82f6", // Blue
    "#6366f1", // Indigo
    "#8b5cf6", // Violet
];

pub const DEFAULT_ACCENT: &str = "#fa2d48";

/// Light, dark, or system-matched appearance mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    #[default]
    Light,
    Dark,
    System,
}

impl AppearanceMode {
    pub const ALL: [AppearanceMode; 3] = [
        AppearanceMode::Light,
        AppearanceMode::Dark,
        AppearanceMode::System,
    ];

    pub fn key(self) -> &'static str {
        match self {
            AppearanceMode::Light => "light",
            AppearanceMode::Dark => "dark",
            AppearanceMode::System => "system",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonoTheme {
    /// Appearance mode: light, dark, or follow system.
    pub mode: AppearanceMode,
    /// Brand accent color as `#rrggbb`, e.g. `"#fa2d48"`.
    pub accent: String,
    /// Corner radius for controls (px).
    pub radius: f32,
    /// Corner radius for covers and cards (px).
    pub cover_radius: f32,
    /// Base font size (px, multiplied by the UI scale).
    pub font_size: f32,
    /// Lyrics page: font size of the active line (px).
    pub lyric_font_size: f32,
    /// Lyrics page: scroll spring factor per frame (0.04..=0.40, higher is snappier).
    pub lyric_scroll_stiffness: f32,
    /// Mouse-wheel glide time constant in seconds (0 disables smoothing).
    pub scroll_smoothness: f32,
    /// Mouse-wheel distance per notch, relative to the system setting.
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

    /// Clamp numeric values into valid ranges and normalize the accent hex string.
    pub fn sanitized(mut self) -> Self {
        self.accent = normalize_hex(&self.accent);
        self.radius = self.radius.clamp(0.0, 16.0).round();
        self.cover_radius = self.cover_radius.clamp(0.0, 20.0).round();
        self.font_size = self.font_size.clamp(12.0, 20.0).round();
        self.lyric_font_size = self.lyric_font_size.clamp(18.0, 40.0).round();
        self.lyric_scroll_stiffness =
            (self.lyric_scroll_stiffness.clamp(0.04, 0.40) * 100.0).round() / 100.0;
        let smoothness = self.scroll_smoothness.clamp(0.0, 0.15);
        self.scroll_smoothness = if smoothness < 0.0025 {
            0.0
        } else {
            (smoothness * 200.0).round() / 200.0
        };
        self.scroll_wheel_distance =
            (self.scroll_wheel_distance.clamp(0.5, 4.0) * 10.0).round() / 10.0;
        self
    }

    /// Whether every field matches [`MonoTheme::default()`].
    pub fn is_default(&self) -> bool {
        let def = Self::default();
        self.mode == def.mode
            && self.accent.eq_ignore_ascii_case(&def.accent)
            && (self.radius - def.radius).abs() < 0.01
            && (self.cover_radius - def.cover_radius).abs() < 0.01
            && (self.font_size - def.font_size).abs() < 0.01
            && (self.lyric_font_size - def.lyric_font_size).abs() < 0.01
            && (self.lyric_scroll_stiffness - def.lyric_scroll_stiffness).abs() < 0.001
            && (self.scroll_smoothness - def.scroll_smoothness).abs() < 0.0005
            && (self.scroll_wheel_distance - def.scroll_wheel_distance).abs() < 0.01
            && self.reduce_motion == def.reduce_motion
    }
}

/// Convert an `Hsla` color to an opaque `#rrggbb` hex string.
pub fn hsla_to_hex(color: Hsla) -> String {
    let rgba = Rgba::from(color);
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", ch(rgba.r), ch(rgba.g), ch(rgba.b))
}

fn normalize_hex(raw: &str) -> String {
    Hsla::parse_hex(raw.trim())
        .map(hsla_to_hex)
        .unwrap_or_else(|_| DEFAULT_ACCENT.to_string())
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
    let t = t.clone().sanitized();
    let mode = match t.mode {
        AppearanceMode::Dark => ThemeMode::Dark,
        AppearanceMode::System => {
            let appearance = window
                .as_ref()
                .map(|w| w.appearance())
                .unwrap_or_else(|| cx.window_appearance());
            match appearance {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
                _ => ThemeMode::Light,
            }
        }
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
        .and_then(|s| toml::from_str::<MonoTheme>(&s).ok())
        .map(MonoTheme::sanitized);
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
    fn default_theme_is_default_and_sanitized() {
        let def = MonoTheme::default();
        assert!(def.is_default());
        assert_eq!(def.clone().sanitized(), def);
    }

    #[test]
    fn sanitize_clamps_out_of_range_values() {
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
        assert_eq!(t.radius, 16.0);
        assert_eq!(t.cover_radius, 0.0);
        assert_eq!(t.font_size, 12.0);
        assert_eq!(t.lyric_font_size, 40.0);
        assert_eq!(t.lyric_scroll_stiffness, 0.40);
        assert_eq!(t.scroll_smoothness, 0.0);
        assert_eq!(t.scroll_wheel_distance, 4.0);
        assert!(t.reduce_motion);
        assert!(!t.is_default());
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
        let parsed = toml::from_str::<MonoTheme>(legacy)
            .expect("parse legacy toml")
            .sanitized();
        assert_eq!(parsed.mode, AppearanceMode::Dark);
        assert_eq!(parsed.accent, "#3b82f6");
        assert_eq!(parsed.radius, 6.0);
        assert_eq!(parsed.cover_radius, 12.0);
        assert_eq!(parsed.font_size, 15.0);
        assert_eq!(parsed.lyric_font_size, 28.0);
        assert_eq!(parsed.lyric_scroll_stiffness, 0.2);
        assert_eq!(parsed.scroll_smoothness, 0.06);
        assert_eq!(parsed.scroll_wheel_distance, 1.5);
    }
}
