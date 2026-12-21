//! Appearance, color, typography, and motion preferences stored in `Settings`.

use std::sync::atomic::{AtomicU32, Ordering};

use gpui_kit::component::{Colorize, Theme, ThemeMode};
use gpui_kit::*;
pub use mono_runtime::preferences::{AppearanceMode, DEFAULT_ACCENT, MonoTheme};
struct CurrentTheme(MonoTheme);
impl Global for CurrentTheme {}
pub trait ThemeExt {
    fn get(cx: &App) -> &MonoTheme;
    fn accent(&self) -> Hsla;
}
impl ThemeExt for MonoTheme {
    fn get(cx: &App) -> &MonoTheme {
        &cx.global::<CurrentTheme>().0
    }
    fn accent(&self) -> Hsla {
        Hsla::parse_hex(&self.accent).unwrap_or_else(|_| Hsla::parse_hex(DEFAULT_ACCENT).unwrap())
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
    cx.set_global(CurrentTheme(t.clone()));
    // One switch for every animation source: GPUI's element animations and
    // springs, plus Mono's own clock-driven tweens / scroll smoothers.
    cx.set_reduce_motion(t.reduce_motion);
    crate::ui::motion::set_reduced_motion(t.reduce_motion);
    Theme::change(mode, window, cx);
    Theme::update(cx, |theme| {
        if mode == ThemeMode::Dark {
            // Soften gpui-kit's pitch-black (#0a0a0a) dark surfaces into the
            // shared graphite palette defined in `design/tokens.json`.
            let dark = &mono_contract::tokens::shared().dark_surface;
            let hex = |s: &str| -> Hsla {
                rgb(mono_contract::tokens::parse_hex_rgb(s)
                    .expect("validated dark_surface token hex"))
                .into()
            };
            let canvas = hex(&dark.canvas);
            let chrome = hex(&dark.chrome);
            let elevated = hex(&dark.elevated);
            let surface = hex(&dark.surface);
            let surface_hover = hex(&dark.surface_hover);
            let surface_active = hex(&dark.surface_active);
            let border = hex(&dark.border);
            let input_border = hex(&dark.input_border);
            let fg = hex(&dark.foreground);
            let muted_fg = hex(&dark.muted_foreground);

            theme.background = canvas;
            theme.foreground = fg;
            theme.muted = surface;
            theme.muted_foreground = muted_fg;
            theme.accent = surface;
            theme.accent_foreground = fg;
            theme.border = border;
            theme.input = input_border;
            theme.window_border = border;

            theme.sidebar = chrome;
            theme.sidebar_foreground = fg;
            theme.sidebar_border = border;
            theme.sidebar_accent = surface;
            theme.sidebar_accent_foreground = fg;

            theme.title_bar = chrome;
            theme.title_bar_border = border;
            theme.status_bar = chrome;
            theme.status_bar_border = border;

            theme.popover = elevated;
            theme.popover_foreground = fg;
            theme.group_box = elevated;
            theme.group_box_foreground = fg;
            theme.accordion = canvas;
            theme.skeleton = elevated;
            theme.description_list_label = elevated;

            theme.colors.list = canvas;
            theme.list_even = elevated.opacity(0.45);
            theme.list_head = elevated.opacity(0.55);
            theme.list_hover = surface.opacity(0.75);
            theme.table = canvas;
            theme.table_even = elevated.opacity(0.45);
            theme.table_head = elevated.opacity(0.55);
            theme.table_hover = surface.opacity(0.75);
            theme.table_row_border = border.opacity(0.7);

            theme.tab_bar = elevated;
            theme.tab_bar_segmented = elevated;
            theme.tab_active = surface;
            theme.tab_active_foreground = fg;

            theme.secondary = surface;
            theme.secondary_hover = surface_hover;
            theme.secondary_active = surface_active;
            theme.secondary_foreground = fg;
            theme.button_secondary = surface;
            theme.button_secondary_hover = surface_hover;
            theme.button_secondary_active = surface_active;
            theme.button_secondary_foreground = fg;
        }
        let radius_mul = mono_contract::tokens::shared().radius.large_multiplier;
        theme.radius = px(t.radius * scale);
        theme.radius_lg = px(t.radius * radius_mul * scale);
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
            advanced_visual_effects: false,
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
