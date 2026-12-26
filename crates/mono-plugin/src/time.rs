//! Clock and timers that also exist inside a plugin.

use std::time::Duration;

/// A moment to measure from, like [`std::time::Instant`].
#[derive(Debug, Clone, Copy)]
pub struct Moment(u64);

impl Moment {
    pub fn now() -> Self {
        Self(mono_core::now_ms())
    }

    pub fn elapsed(self) -> Duration {
        Duration::from_millis(mono_core::now_ms().saturating_sub(self.0))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn sleep(duration: Duration) {
    tokio::time::sleep(duration).await;
}

#[cfg(target_arch = "wasm32")]
pub async fn sleep(duration: Duration) {
    let ms = duration.as_millis() as u64;
    let _ = crate::guest::operation(crate::wire::Operation::Sleep { ms }).await;
}
