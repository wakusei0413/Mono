//! What a platform plugin is written against.
//!
//! A platform is a normal [`mono_core::MusicProvider`]. As long as it uses
//! [`http`], [`random`] and [`time`] for the outside world, the same crate builds natively
//! (tests, examples) and as a WebAssembly plugin with [`export_provider!`].
//!
//! The plugin side is one long-lived, single-threaded instance. The host puts
//! a call in ([`wire::Call`]), the plugin runs until it waits for something,
//! and the host comes back when that something (an HTTP response, a timer) is
//! there. Any number of calls and requests can be under way at once.

pub mod http;
pub mod random;
pub mod time;
pub mod wire;

#[cfg(target_arch = "wasm32")]
#[doc(hidden)]
pub mod guest;

/// Export a [`mono_core::MusicProvider`] as a plugin. `$manifest` is the path
/// of its `plugin.json` ([`wire::Manifest`]), which the host reads without
/// running the plugin.
#[macro_export]
macro_rules! export_provider {
    ($new:expr, $manifest:literal) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            const JSON: &[u8] = include_bytes!($manifest);
            #[unsafe(link_section = "mono:plugin")]
            #[used]
            static MANIFEST: [u8; JSON.len()] = {
                let mut bytes = [0; JSON.len()];
                let mut i = 0;
                while i < bytes.len() {
                    bytes[i] = JSON[i];
                    i += 1;
                }
                bytes
            };

            #[unsafe(no_mangle)]
            extern "C" fn mono_init() {
                $crate::guest::init(::std::sync::Arc::new($new));
            }
        };
    };
}
