//! Verify all 4 fixes end-to-end with the saved YouTube Music session.

use mono_core::{MusicProvider, PlaybackRoute, Quality, storage};
use mono_provider_ytmusic::YouTubeMusicProvider;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let p = YouTubeMusicProvider::new();
    if let Some(sess) = storage::load::<String>("ytmusic-session.json") {
        p.import_session(&sess);
    }

    println!("=== 1. Home (authenticated) ===");
    let home = p.home().await?;
    println!("sections = {}", home.len());
    for s in &home {
        match s {
            mono_core::HomeSection::DailyHero { title, subtitle } => {
                println!("  [DailyHero] {title} - {subtitle}");
            }
            mono_core::HomeSection::PlaylistGrid { title, items } => {
                println!("  [Grid] {title} ({} items)", items.len());
            }
            mono_core::HomeSection::TrackGrid { title, items } => {
                println!("  [TrackGrid] {title} ({} items)", items.len());
            }
        }
    }

    println!("\n=== 2. Stream duration for a 0ms-metadata track (YhiQDARUJ7Y) ===");
    if let PlaybackRoute::Stream(src) = p.stream("YhiQDARUJ7Y", Quality::Higher).await? {
        println!(
            "  format={} br={} size={} duration_ms={:?}",
            src.format, src.bitrate, src.size, src.duration_ms
        );
    }

    println!("\n=== 3. Comments total, timestamps, hot vs latest, and pagination ===");
    let c1 = p.comments("SJKoWAd5ySo", 0, 30).await?;
    println!(
        "  p1: total={} hot={} latest={} has_more={}",
        c1.total,
        c1.hot.len(),
        c1.comments.len(),
        c1.has_more
    );
    if let Some(h) = c1.hot.first() {
        println!(
            "  hot[0]: time_ms={} loc={:?} user={}",
            h.time_ms, h.location, h.user.nickname
        );
    }
    if let Some(l) = c1.comments.first() {
        println!(
            "  latest[0]: time_ms={} loc={:?} user={}",
            l.time_ms, l.location, l.user.nickname
        );
    }
    let c2 = p
        .comments("SJKoWAd5ySo", c1.comments.len() as u32, 30)
        .await?;
    let overlap = c2
        .comments
        .iter()
        .filter(|b| c1.comments.iter().any(|a| a.id == b.id))
        .count();
    println!(
        "  p2: latest={} has_more={} overlap_with_p1={}",
        c2.comments.len(),
        c2.has_more,
        overlap
    );
    Ok(())
}
