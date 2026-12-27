//! Experimental LX Music custom source script runtime & zero-config `MusicProvider` for Mono.
//!
//! Runs standard LX Music `.js` custom source scripts (such as `allinone/latest.js`
//! from `https://github.com/pdone/lx-music-source`) inside a pure-Rust JavaScript
//! engine (`boa_engine`) with a faithful `globalThis.lx` host API.

pub mod crypto;
pub mod meta;
pub mod provider;
pub mod runtime;
pub mod store;

pub use meta::{DeclaredSource, InitPayload, ScriptMeta, mono_provider_to_lx_source};
pub use provider::{LxMusicProvider, PROVIDER_ID, platform_descriptor};
pub use runtime::{LxMusicInfo, LxScriptRunner};
pub use store::{LxSourceEntry, LxSourceManager};
