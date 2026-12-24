//! Cross-platform GPU shader visual-effects backend powered by `wgpu` and
//! single WGSL shader sources (`shaders/backdrop.wgsl`, `shaders/crystal.wgsl`,
//! `shaders/lyrics.wgsl`).
//!
//! Runs natively across Windows (DX12 / Vulkan), macOS (Metal), and Linux
//! (Vulkan) with zero platform-specific shader copies and zero `unsafe` code:
//! - Pass 1 (`ps_mesh_backdrop`): 5-lobe rotated elliptical Oklab Gaussian
//!   flowing mesh gradient with readability shaping, vignette, and IGN dithering.
//! - Pass 2 & 3 (`ps_blur_h` / `ps_blur_v`): Two-pass separable Gaussian blur
//!   for the frosted player-bar glass strip.
//! - Ambient waveform (`ps_ambient_wave`): Luminous audio waveform ribbons.
//! - 3D optical crystal cover (`crystal.wgsl` + `crystal_resolve.wgsl`).
//! - Unified lyrics optical bloom, DoF blur, and edge fade (`lyrics.wgsl`).

mod backdrop;
mod crystal;
pub mod crystal_mesh;
mod engine;
mod lyrics_fx;
pub mod palette;

pub use backdrop::{GpuBackdropOutput, WGSL_SOURCE, render_ambient_wave, render_backdrop};
pub use crystal::{
    CRYSTAL_OVERSCAN, CRYSTAL_WGSL_SOURCE, CrystalRenderParams, cover_tint, render_crystal_cover,
};
pub use engine::{is_available, is_ready, set_device_generation};
pub use lyrics_fx::{LYRICS_WGSL_SOURCE, LyricsGpuParams, render_lyrics_line};
pub use palette::{
    BackdropPalette, Oklab, extract_palette_from_bgra, oklab_to_linear_rgb, oklab_to_srgb_f32, render_mesh_bgra_cpu,
    srgb_u8_to_oklab,
};
