//! `theme.toml`: visual knobs that can be tuned without recompiling.
//! The file is polled and re-applied on save (hot reload).

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use gpui_kit::component::{Colorize, Theme, ThemeMode, ThemeTokens};
use gpui_kit::*;
use serde::Deserialize;

const DEFAULT_THEME: &str = include_str!("../theme.toml");

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MonoTheme {
    /// "light", "dark" or "system".
    pub mode: String,
    /// Brand accent color, e.g. "#fa2d48".
    pub accent: String,
    /// Corner radius for controls (px).
    pub radius: f32,
    /// Corner radius for covers and cards (px).
    pub cover_radius: f32,
    /// Base font size (px).
    pub font_size: f32,
    /// Lyrics page: font size of the active line (px).
    pub lyric_font_size: f32,
    /// Lyrics page: scroll spring factor per frame (0..1, higher is snappier).
    pub lyric_scroll_stiffness: f32,
    /// Mouse-wheel glide time constant in seconds (0 disables smoothing).
    pub scroll_smoothness: f32,
    /// Mouse-wheel distance per notch, relative to the system setting.
    pub scroll_wheel_distance: f32,
}

impl Default for MonoTheme {
    fn default() -> Self {
        Self {
            mode: "light".into(),
            accent: "#fa2d48".into(),
            radius: 8.0,
            cover_radius: 10.0,
            font_size: 15.0,
            lyric_font_size: 26.0,
            lyric_scroll_stiffness: 0.14,
            scroll_smoothness: 0.045,
            scroll_wheel_distance: 2.0,
        }
    }
}

impl Global for MonoTheme {}

impl MonoTheme {
    pub fn get(cx: &App) -> &MonoTheme {
        cx.global::<MonoTheme>()
    }

    pub fn accent(&self) -> Hsla {
        Hsla::parse_hex(&self.accent).unwrap_or_else(|_| Hsla::parse_hex("#fa2d48").unwrap())
    }
}

pub fn theme_path() -> PathBuf {
    // During development, edit the file in the source tree directly.
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("theme.toml");
    if cfg!(debug_assertions) && dev.exists() {
        return dev;
    }
    let path = mono_core::storage::data_dir().join("theme.toml");
    if !path.exists() {
        let _ = std::fs::write(&path, DEFAULT_THEME);
    }
    path
}

fn read(path: &PathBuf) -> MonoTheme {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| match toml::from_str::<MonoTheme>(&s) {
            Ok(t) => Some(t),
            Err(e) => {
                log::warn!("theme.toml: {e}");
                None
            }
        })
        .unwrap_or_default()
}

fn apply(t: MonoTheme, window: Option<&mut Window>, cx: &mut App) {
    let mode = match t.mode.as_str() {
        "dark" => ThemeMode::Dark,
        "system" => match window.as_ref().map(|w| w.appearance()) {
            Some(WindowAppearance::Dark | WindowAppearance::VibrantDark) => ThemeMode::Dark,
            _ => ThemeMode::Light,
        },
        _ => ThemeMode::Light,
    };
    Theme::change(mode, window, cx);
    let accent = t.accent();
    let theme = Theme::global_mut(cx);
    let scale = crate::ui::widgets::scale();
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
    theme.button_primary_foreground = white();
    theme.primary_foreground = white();
    theme.switch = accent;
    // Components read the resolved tokens; rebuild them from the edited palette.
    theme.tokens = ThemeTokens::from(&theme.colors);
    cx.set_global(t);
    cx.refresh_windows();
}

/// Re-apply the current theme (e.g. after the UI scale changed).
pub fn reapply(cx: &mut App) {
    let t = cx
        .try_global::<MonoTheme>()
        .cloned()
        .unwrap_or_else(|| read(&theme_path()));
    apply(t, None, cx);
}

pub fn init(cx: &mut App) {
    let path = theme_path();
    apply(read(&path), None, cx);

    // Hot reload: poll the modification time.
    cx.spawn(async move |cx| {
        let mtime = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let mut last: Option<SystemTime> = mtime(&path);
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let now = mtime(&path);
            if now != last {
                last = now;
                let t = read(&path);
                log::info!("theme.toml reloaded");
                cx.update(|cx| apply(t, None, cx));
            }
        }
    })
    .detach();
}
