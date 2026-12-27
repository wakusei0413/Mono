//! Live smoke test for `mono-provider-lxmusic`.
//!
//! Usage:
//!   cargo run -p mono-provider-lxmusic --example smoke -- 晴天

use anyhow::Result;
use mono_core::{MusicProvider, PlaybackRoute, Quality, SearchKind, SearchResults};
use mono_provider_lxmusic::LxMusicProvider;

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let keyword = std::env::args().nth(1).unwrap_or_else(|| "晴天".into());
    let provider = LxMusicProvider::new();

    let page = provider.search(&keyword, SearchKind::Tracks, 0, 5).await?;
    let SearchResults::Tracks(tracks) = page.results else {
        anyhow::bail!("unexpected results");
    };
    println!(
        "Search '{keyword}': {} total, top {}:",
        page.total,
        tracks.len()
    );
    for (i, t) in tracks.iter().enumerate() {
        println!(
            "  [{}] {} - {} ({})",
            i + 1,
            t.name,
            t.artist_names(),
            t.id()
        );
    }

    let first = tracks.first().expect("at least one track");
    match provider.stream(first.id(), Quality::Higher).await? {
        PlaybackRoute::Stream(s) => {
            println!(
                "Stream OK: {} {}kbps -> {}",
                s.format,
                s.bitrate / 1000,
                s.url
            );
        }
        PlaybackRoute::Delegated(_) => println!("Delegated"),
    }

    let lyrics = provider.lyrics(first.id()).await?;
    println!("Lyrics OK: {} lines", lyrics.lines.len());
    Ok(())
}
