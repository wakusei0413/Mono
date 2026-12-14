//! A small multi-threaded Tokio runtime for network I/O. GPUI tasks await
//! its `JoinHandle`s, which are executor-agnostic futures.

use std::sync::OnceLock;

use tokio::runtime::{Builder, Handle, Runtime};

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

pub fn handle() -> Handle {
    RUNTIME
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("mono-io")
                .enable_all()
                .build()
                .expect("tokio runtime")
        })
        .handle()
        .clone()
}
