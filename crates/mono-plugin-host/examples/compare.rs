//! Speed and memory of the Bilibili plugin, compiled and interpreted, next to
//! the same code built natively. Reads public data only.
//!
//! `cargo run --release -p mono-plugin-host --example compare -- 晴天`

use std::time::{Duration, Instant};

use mono_core::{MusicProvider, Quality, SearchKind, SearchResults};
use mono_plugin_host::{Mode, Packages, Plugin, PluginProvider};

const ROUNDS: usize = 3;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    env_logger::init();
    let keyword = std::env::args().nth(1).unwrap_or_else(|| "晴天".into());
    println!(
        "plugin: {} KB",
        &Packages::built().wasm("bilibili").unwrap().len() / 1024
    );

    let native = mono_provider_bilibili::BilibiliProvider::new();
    println!(
        "\nnative\n{}",
        run(&native, &keyword, || Duration::ZERO).await?
    );

    let dir = std::env::temp_dir().join("mono-plugin-compare");
    for mode in [Mode::Native, Mode::Interpreted] {
        let _ = std::fs::remove_dir_all(&dir);
        let start = Instant::now();
        Plugin::load(
            &Packages::built().wasm("bilibili").unwrap(),
            mode,
            Some(&dir),
        )?;
        let compile = start.elapsed();
        let start = Instant::now();
        let plugin = Plugin::load(
            &Packages::built().wasm("bilibili").unwrap(),
            mode,
            Some(&dir),
        )?;
        let load = start.elapsed();
        let start = Instant::now();
        let provider = PluginProvider::new(plugin)?;
        let begin = start.elapsed();
        println!("\n{mode:?}: compile {compile:.1?}, load again {load:.1?}, start {begin:.1?}");
        println!("{}", run(&provider, &keyword, || provider.busy()).await?);
        println!("memory {} KB", provider.memory() / 1024);
    }
    Ok(())
}

async fn run(
    p: &dyn MusicProvider,
    keyword: &str,
    busy: impl Fn() -> Duration,
) -> anyhow::Result<String> {
    let mut lines = Vec::new();
    let mut track = String::new();
    for name in ["search", "home", "stream", "comments", "album", "suggest"] {
        let mut times = Vec::new();
        let before = busy();
        let mut count = 0;
        for _ in 0..ROUNDS {
            let start = Instant::now();
            count = match name {
                "search" => {
                    let page = p.search(keyword, SearchKind::Tracks, 0, 20).await?;
                    let SearchResults::Tracks(tracks) = page.results else {
                        anyhow::bail!("tracks expected")
                    };
                    track = tracks[0].id().to_string();
                    tracks.len()
                }
                "home" => p.home().await?.len(),
                "stream" => {
                    p.stream(&track, Quality::Higher).await?;
                    1
                }
                "comments" => p.comments(&track, 0, 20).await?.comments.len(),
                "album" => p.album(&track).await?.1.len(),
                _ => p.search_suggestions("晴").await?.len(),
            };
            times.push(start.elapsed());
        }
        times.sort();
        let computing = (busy() - before) / ROUNDS as u32;
        lines.push(format!(
            "  {name:9} {:>8.1?} median, computing {computing:>8.1?} ({count} items)",
            times[ROUNDS / 2]
        ));
    }
    Ok(lines.join("\n"))
}
