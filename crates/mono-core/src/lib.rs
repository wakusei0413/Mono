//! Mono shared core.
//!
//! Everything here is UI-agnostic so the desktop (GPUI) and future mobile
//! (UniFFI) front-ends can share it.

pub mod cookies;
#[cfg(feature = "native")]
pub mod db;
#[cfg(feature = "native")]
pub mod ffmpeg;
pub mod lyrics;
pub mod model;
#[cfg(feature = "native")]
mod pinyin;
pub mod platform;
pub mod provider;
#[cfg(feature = "native")]
pub mod queue;
#[cfg(feature = "native")]
pub mod storage;

rust_i18n::i18n!("locales", fallback = "en");

pub use cookies::parse_cookie_input;
#[cfg(feature = "native")]
pub use db::{Database, DatabaseStartupWarning, HybridPlaylistRecord};
pub use lyrics::{LyricLine, LyricWord, Lyrics};
pub use model::*;
#[cfg(feature = "native")]
pub use pinyin::pinyin_keys;
pub use platform::{Platform, ProviderId};
pub use provider::{
    Capabilities, Capability, Credentials, LoginChallenge, LoginMethod, LoginStatus, MusicProvider,
    ProviderCapabilities, QrImage, QrVariant, SessionExpired, SessionHealth, Unsupported,
    clean_keywords, is_session_expired, is_unsupported, unsupported,
};
#[cfg(feature = "native")]
pub use queue::{PlayMode, PlayQueue};
