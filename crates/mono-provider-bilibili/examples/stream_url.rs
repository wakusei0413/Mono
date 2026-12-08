//! Print a playable audio URL for a track id: `--example stream_url -- BV…`
use mono_core::{MusicProvider, PlaybackRoute, Quality};
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let id = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "BV1We4y1g7sj".into());
    let q = match std::env::args().nth(2).as_deref() {
        Some("std") => Quality::Standard,
        Some("hires") => Quality::HiRes,
        _ => Quality::Higher,
    };
    let p = mono_provider_bilibili::BilibiliProvider::new();
    if let PlaybackRoute::Stream(s) = p.stream(&id, q).await? {
        println!("{}", s.url);
    }
    Ok(())
}
