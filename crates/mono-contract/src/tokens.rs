//! Shared cross-platform design tokens loaded from `design/tokens.json`.
//!
//! All frontends (GPUI desktop, future SwiftUI iOS/tvOS, future Compose Android/TV)
//! derive their baseline colors, radii, typography, and motion constants from this
//! single source of truth so visual language stays coherent without forcing every
//! platform onto one UI toolkit.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// Raw canonical JSON embedded at compile time.
pub const TOKENS_JSON: &str = include_str!("../../../design/tokens.json");

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignTokens {
    pub schema_version: u32,
    pub brand: BrandTokens,
    pub dark_surface: SurfaceTokens,
    pub light_surface: SurfaceTokens,
    pub radius: RadiusTokens,
    pub typography: TypographyTokens,
    pub motion: MotionTokens,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrandTokens {
    pub accent: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceTokens {
    pub canvas: String,
    pub chrome: String,
    pub elevated: String,
    pub surface: String,
    pub surface_hover: String,
    pub surface_active: String,
    pub border: String,
    pub input_border: String,
    pub foreground: String,
    pub muted_foreground: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadiusTokens {
    pub control_px: f32,
    pub cover_px: f32,
    pub large_multiplier: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypographyTokens {
    pub base_font_size_px: f32,
    pub lyric_font_size_px: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MotionTokens {
    pub lyric_scroll_stiffness: f32,
    pub scroll_smoothness_secs: f32,
    pub scroll_wheel_distance: f32,
}

/// Parse a `#rrggbb` hex token into `0xRRGGBB`.
pub fn parse_hex_rgb(hex: &str) -> Result<u32, String> {
    let raw = hex
        .strip_prefix('#')
        .ok_or_else(|| format!("hex token must start with '#': {hex:?}"))?;
    if raw.len() != 6 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("hex token must be #rrggbb: {hex:?}"));
    }
    u32::from_str_radix(raw, 16).map_err(|e| format!("invalid hex token {hex:?}: {e}"))
}

/// Parsed, cached canonical design tokens from `design/tokens.json`.
pub fn shared() -> &'static DesignTokens {
    static TOKENS: OnceLock<DesignTokens> = OnceLock::new();
    TOKENS.get_or_init(|| {
        serde_json::from_str(TOKENS_JSON).expect("design/tokens.json must match DesignTokens")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_tokens_parse_and_have_valid_hex_colors() {
        let t = shared();
        assert_eq!(t.schema_version, 1);
        parse_hex_rgb(&t.brand.accent).unwrap_or_else(|e| panic!("{e}"));
        for surface in [&t.dark_surface, &t.light_surface] {
            for hex in [
                &surface.canvas,
                &surface.chrome,
                &surface.elevated,
                &surface.surface,
                &surface.surface_hover,
                &surface.surface_active,
                &surface.border,
                &surface.input_border,
                &surface.foreground,
                &surface.muted_foreground,
            ] {
                parse_hex_rgb(hex).unwrap_or_else(|e| panic!("{e}"));
            }
        }
        assert!(t.radius.control_px > 0.0);
        assert!(t.radius.cover_px > 0.0);
        assert!(t.typography.base_font_size_px > 0.0);
        assert!(t.typography.lyric_font_size_px > t.typography.base_font_size_px);
    }
}
