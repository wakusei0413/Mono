//! Tries what a phone with the native half `runtime` would do with a release on a server:
//! `cargo run -p mono-runtime --example phone_update -- http://127.0.0.1:8791 <runtime>`

use std::sync::Arc;

use mono_runtime::preferences::UpdateChannel;
use mono_runtime::updates::{Installed, check, fetch};

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let server = args.next().expect("the server");
    let installed = Installed {
        runtime: args.next().unwrap_or_default(),
        ..Default::default()
    };
    mono_runtime::runtime::handle().block_on(async {
        let Some(update) = check(UpdateChannel::Nightly, &installed, Some(&server)).await? else {
            println!("up to date");
            return Ok(());
        };
        println!("{:?} {}", update.kind, update.release.version);
        let dir = std::env::temp_dir().join("mono-phone-update");
        let path = fetch(&update, &dir, Some(&server), Arc::new(|_| {})).await?;
        println!("verified {}", path.display());
        Ok(())
    })
}
