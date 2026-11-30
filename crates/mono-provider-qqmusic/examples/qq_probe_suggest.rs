//! Read-only probe of QQ Music's search-box endpoints:
//! `cargo run -p mono-provider-qqmusic --example qq_probe_suggest -- 晴`
use mono_provider_qqmusic::QqMusicProvider;
use serde_json::json;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let kw = std::env::args().nth(1).unwrap_or_else(|| "晴".into());
    let p = QqMusicProvider::new();
    let hot = p
        .raw_musicu(
            "music.musicsearch.HotkeyService",
            "GetHotkeyForQQMusicMobile",
            json!({ "searchid": "", "remoteplace": "txt.miniapp.wxada7aab80ba27074", "from": "music_search" }),
        )
        .await;
    println!("hotkey: {}\n", short(hot));
    let sb = p
        .raw_musicu(
            "music.smartboxCgi.SmartBoxCgi",
            "GetSmartBoxResult",
            json!({ "search_id": "", "query": kw, "num_per_page": 10, "page_idx": 1 }),
        )
        .await;
    println!("smartbox musicu: {}\n", short(sb));
    let url = format!(
        "https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg?key={}&format=json&inCharset=utf-8&outCharset=utf-8",
        urlencode(&kw)
    );
    let text = reqwest::Client::new()
        .get(url)
        .header("Referer", "https://y.qq.com/")
        .send()
        .await?
        .text()
        .await?;
    println!(
        "smartbox_new: {}",
        text.chars().take(900).collect::<String>()
    );
    Ok(())
}

fn short(r: anyhow::Result<serde_json::Value>) -> String {
    match r {
        Ok(v) => v.to_string().chars().take(900).collect(),
        Err(e) => format!("ERR {e}"),
    }
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}
