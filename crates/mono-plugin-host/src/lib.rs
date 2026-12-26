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
pub use mono_plugin::wire::{Kind, Manifest};
pub use provider::PluginProvider;
pub use shelf::{
    Entry, MAX_SIZE, Origin, check, install, is_native, list, open, remove, restore, set_enabled,
    try_out,
};

/// The plugins that ship with Mono.
pub mod bundled {
    use crate::{manifest, shelf::Shipped};

    macro_rules! plugins {
        ($($name:ident = $file:literal;)*) => {$(
            pub const $name: &[u8] =
                include_bytes!(concat!(env!("OUT_DIR"), "/", $file, ".wasm"));
        )*};
    }
    plugins! {
        APPLEMUSIC = "applemusic";
        BILIBILI = "bilibili";
        NETEASE = "netease";
        QQMUSIC = "qqmusic";
        YTMUSIC = "ytmusic";
    }

    /// Spotify streams over its own protocol, which plugins can't speak, so it
    /// is compiled into the app and only managed like a plugin.
    const SPOTIFY: &str = include_str!("../../mono-provider-spotify/plugin.json");

    /// In display order. The ones that are off aren't ready for everyone.
    pub(crate) fn all() -> Vec<Shipped> {
        let plugin = |wasm, enabled| Shipped {
            wasm: Some(wasm),
            manifest: manifest(wasm).expect("a bundled plugin"),
            enabled,
        };
        vec![
            plugin(NETEASE, true),
            plugin(QQMUSIC, false),
            plugin(YTMUSIC, false),
            Shipped {
                wasm: None,
                manifest: serde_json::from_str(SPOTIFY).expect("a valid plugin.json"),
                enabled: false,
            },
            plugin(APPLEMUSIC, false),
            plugin(BILIBILI, true),
        ]
    }
}
