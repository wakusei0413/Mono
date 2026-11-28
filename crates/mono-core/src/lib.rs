//! Mono shared core.
//!
//! Everything here is UI-agnostic so the desktop (GPUI) and future mobile
//! (UniFFI) front-ends can share it.

pub mod lyrics;
pub mod model;
pub mod provider;
pub mod queue;
pub mod storage;

pub use lyrics::{LyricLine, Lyrics};
pub use model::*;
pub use provider::{LoginMethod, MusicProvider, ProviderCapabilities, QrImage, QrLogin, QrStatus};
pub use queue::{PlayMode, PlayQueue};
