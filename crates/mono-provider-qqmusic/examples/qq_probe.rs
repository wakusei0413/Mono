//! Read-only QQ Music `musicu.fcg` endpoint probe using the saved session.
//!
//! Run: `cargo run -p mono-provider-qqmusic --example probe -- <module> <method> '<json_param>'`

use mono_core::{MusicProvider, storage};
use mono_provider_qqmusic::QqMusicProvider;
use serde_json::Value;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let module = args
        .next()
        .unwrap_or_else(|| "music.UserInfo.userInfoServer".into());
    let method = args.next().unwrap_or_else(|| "GetLoginUserInfo".into());
    let param: Value = args
        .next()
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or_else(|| serde_json::json!({}));

    let qq = QqMusicProvider::new();
    if let Some(session) = storage::load::<String>("qqmusic-session.json") {
        qq.import_session(&session);
        println!("Loaded saved session (logged_in={})", qq.is_logged_in());
    }
    let resp = qq.raw_musicu(&module, &method, param).await?;
    println!("{}", serde_json::to_string_pretty(&resp)?);
    Ok(())
}
