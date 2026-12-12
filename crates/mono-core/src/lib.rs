//! Mono shared core.
//!
//! Everything here is UI-agnostic so the desktop (GPUI) and future mobile
//! (UniFFI) front-ends can share it.

pub mod cookies;
pub mod db;
pub mod ffmpeg;
pub mod lyrics;
pub mod model;
pub mod provider;
pub mod queue;
pub mod storage;

rust_i18n::i18n!("locales", fallback = "en");

pub use cookies::parse_cookie_input;
pub use db::{Database, DatabaseStartupWarning, HybridPlaylistRecord};
pub use lyrics::{LyricLine, LyricWord, Lyrics};
pub use model::*;
pub use provider::{
    Capabilities, Capability, Credentials, LoginChallenge, LoginMethod, LoginStatus, MusicProvider,
    ProviderCapabilities, QrImage, QrVariant, SessionExpired, SessionHealth, Unsupported,
    clean_keywords, is_session_expired, is_unsupported, unsupported,
};
pub use queue::{PlayMode, PlayQueue};
