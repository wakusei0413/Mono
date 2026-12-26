//! Runs platform plugins (WebAssembly, written against `mono-plugin`) as
//! normal [`mono_core::MusicProvider`]s, the same way on every platform.
//!
//! A plugin has no access to files, the network or other plugins. It asks this
//! host for HTTP requests, which only go to the servers in its manifest, and
//! hands back data. Audio never passes through it: `stream` returns an address
//! and Mono's own engine plays it. Memory and running time are limited, and a
//! plugin that crashes is started again without affecting the app.

mod engine;
mod instance;
mod provider;
mod shelf;

pub use engine::{Mode, Plugin, manifest};
pub use provider::PluginProvider;
pub use shelf::{open, platforms};

/// The plugins that ship with Mono.
pub mod bundled {
    pub const ALL: [&[u8]; 2] = [NETEASE, BILIBILI];
    pub const BILIBILI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bilibili.wasm"));
    pub const NETEASE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/netease.wasm"));
}
