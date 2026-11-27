//! Read-only probes with the saved session.
use mono_core::MusicProvider;
use mono_provider_netease::NetEaseProvider;
use serde_json::{Value, json};

fn pick(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .map(|k| format!("{k}={}", v[*k]))
        .collect::<Vec<_>>()
        .join(" ")
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let p = NetEaseProvider::new();
    let path =
        std::path::PathBuf::from(std::env::var("APPDATA")?).join("Mono/netease-session.json");
    let s: String = serde_json::from_slice(&std::fs::read(path)?)?;
    p.import_session(&s);
    let u = p.current_user().await?;
    println!("user ok: {}", u.is_some());
    // 晴天 (Jay Chou) and a VIP-ish song
    let v = p
        .raw_weapi(
            "/v3/song/detail",
            json!({"c": r#"[{"id":186016},{"id":1357807399}]"#}),
        )
        .await?;
    for pr in v["privileges"].as_array().unwrap() {
        println!(
            "privilege: {}",
            pick(
                pr,
                &[
                    "id",
                    "fee",
                    "pl",
                    "maxbr",
                    "plLevel",
                    "maxBrLevel",
                    "dlLevel",
                    "playMaxBrLevel"
                ]
            )
        );
    }
    let v = p
        .raw_weapi(
            "/v6/playlist/detail",
            json!({"id": "3778678", "n": 1, "s": 8}),
        )
        .await?;
    println!(
        "playlist subscribed: {}",
        pick(&v["playlist"], &["subscribed", "subscribedCount"])
    );
    let v = p
        .raw_weapi("/album/detail/dynamic", json!({"id": "34720827"}))
        .await;
    println!(
        "album dynamic: {}",
        v.map(|v| pick(&v, &["isSub", "subCount", "code"]))
            .unwrap_or_else(|e| e.to_string())
    );
    let v = p
        .raw_weapi(
            "/album/sublist",
            json!({"limit": 3, "offset": 0, "total": true}),
        )
        .await;
    println!(
        "album sublist: {}",
        v.map(|v| format!("count={} first={}", v["count"], v["data"][0]["name"]))
            .unwrap_or_else(|e| e.to_string())
    );
    let v = p
        .raw_weapi("/artist/head/info/get", json!({"id": "6452"}))
        .await;
    println!(
        "artist head: {}",
        v.map(|v| pick(&v["data"]["artist"], &["name"])
            + &format!(" followed={}", v["data"]["user"]["followed"]))
            .unwrap_or_else(|e| e.to_string())
    );
    let v = p
        .raw_weapi(
            "/artist/sublist",
            json!({"limit": 3, "offset": 0, "total": true}),
        )
        .await;
    println!(
        "artist sublist: {}",
        v.map(|v| format!("count={} first={}", v["count"], v["data"][0]["name"]))
            .unwrap_or_else(|e| e.to_string())
    );
    println!("qualities 186016: {:?}", p.track_qualities("186016").await?);
    println!(
        "qualities 1357807399: {:?}",
        p.track_qualities("1357807399").await?
    );
    println!(
        "saved albums: {:?}",
        p.saved_albums()
            .await?
            .iter()
            .map(|a| a.name.clone())
            .collect::<Vec<_>>()
    );
    println!(
        "followed artists: {:?}",
        p.followed_artists()
            .await?
            .iter()
            .map(|a| a.name.clone())
            .collect::<Vec<_>>()
    );
    Ok(())
}
