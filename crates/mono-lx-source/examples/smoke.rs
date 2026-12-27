//! Live smoke test against `https://github.com/pdone/lx-music-source`.
//!
//! Usage:
//!   cargo run -p mono-lx-source --example smoke
//!   cargo run -p mono-lx-source --example smoke -- <script_url_or_path> <wy|tx> <song_id> <quality>

use std::time::Duration;

use anyhow::Result;
use mono_lx_source::{LxMusicInfo, LxScriptRunner};

const DEFAULT_SCRIPT_URL: &str =
    "https://raw.githubusercontent.com/pdone/lx-music-source/main/allinone/latest.js";

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let from = args
        .first()
        .map(String::as_str)
        .unwrap_or(DEFAULT_SCRIPT_URL);
    let source = args.get(1).map(String::as_str).unwrap_or("wy");
    // Default: NetEase song 186016 (晴天 - 周杰伦)
    let song_id = args.get(2).map(String::as_str).unwrap_or("186016");
    let quality = args.get(3).map(String::as_str).unwrap_or("320k");

    println!("Loading LX Music source from: {from}");
    let code = if from.starts_with("http://") || from.starts_with("https://") {
        reqwest::get(from).await?.error_for_status()?.text().await?
    } else {
        std::fs::read_to_string(from)?
    };
    println!("Script size: {} bytes", code.len());

    let runner = LxScriptRunner::spawn(code).await?;
    println!(
        "Initialized: {} {} (by {})",
        runner.meta().name,
        runner.meta().version,
        runner.meta().author
    );
    for (plat, decl) in &runner.init().sources {
        println!("  source {plat}: qualities={:?}", decl.qualitys);
    }

    let info = LxMusicInfo {
        songmid: song_id.to_string(),
        id: song_id.to_string(),
        str_media_mid: Some(song_id.to_string()),
        hash: None,
        name: "晴天".to_string(),
        singer: "周杰伦".to_string(),
        album_name: "叶惠美".to_string(),
        interval: "04:29".to_string(),
    };

    println!("\nResolving musicUrl: source={source}, id={song_id}, quality={quality} ...");
    let started = std::time::Instant::now();
    match runner
        .resolve_music_url(source, quality, info, Duration::from_secs(15))
        .await
    {
        Ok(url) => {
            println!("SUCCESS in {:?}!\nURL: {url}", started.elapsed());
        }
        Err(e) => {
            println!("FAILED in {:?}: {e:#}", started.elapsed());
            std::process::exit(1);
        }
    }
    Ok(())
}
