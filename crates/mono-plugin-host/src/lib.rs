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
mod packages;
mod provider;
mod shelf;

pub use engine::{Mode, Plugin, manifest};
pub use mono_plugin::wire::{Kind, Manifest};
pub use packages::Packages;
pub use provider::PluginProvider;
pub use shelf::{
    Entry, MAX_SIZE, Origin, Synced, available, check, folder, install, list, open, remove,
    restore, set_enabled, setup, sync, try_out,
};
