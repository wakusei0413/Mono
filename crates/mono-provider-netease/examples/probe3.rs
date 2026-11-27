//! Read-only probes: red-heart count, comments, artist albums.
use mono_core::MusicProvider;
use mono_provider_netease::NetEaseProvider;
use serde_json::{Value, json};

fn shape(v: &Value, depth: usize) -> String {
    match v {
        Value::Object(m) if depth > 0 => format!(
            "{{{}}}",
            m.iter()
                .take(16)
                .map(|(k, v)| format!("{k}: {}", shape(v, depth - 1)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Array(a) if depth > 0 => format!(
            "[{} x {}]",
            a.len(),
            a.first().map(|x| shape(x, depth - 1)).unwrap_or_default()
        ),
        Value::String(s) => format!("{:?}", s.chars().take(24).collect::<String>()),
        o => o.to_string().chars().take(24).collect(),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let p = NetEaseProvider::new();
    let path =
        std::path::PathBuf::from(std::env::var("APPDATA")?).join("Mono/netease-session.json");
    let s: String = serde_json::from_slice(&std::fs::read(path)?)?;
    p.import_session(&s);
    p.current_user().await?;
    let id = "1357807399";
    for (name, r) in [
        (
            "red weapi",
            p.raw_weapi("/song/red/count", json!({"songId": id})).await,
        ),
        (
            "red eapi",
            p.raw_eapi("/song/red/count", json!({"songId": id})).await,
        ),
    ] {
        println!(
            "{name}: {}",
            r.map(|v| shape(&v, 2)).unwrap_or_else(|e| e.to_string())
        );
    }
    let r = p
        .raw_weapi(
            &format!("/v1/resource/comments/R_SO_4_{id}"),
            json!({"rid": id, "limit": 2, "offset": 0, "beforeTime": 0}),
        )
        .await;
    println!(
        "comments v1: {}",
        r.map(|v| shape(&v, 3)).unwrap_or_else(|e| e.to_string())
    );
    let r = p.raw_eapi("/v2/resource/comments", json!({"threadId": format!("R_SO_4_{id}"), "pageNo": 1, "pageSize": 2, "showInner": true, "sortType": 99, "cursor": "0"})).await;
    println!(
        "comments v2: {}",
        r.map(|v| shape(&v["data"], 3))
            .unwrap_or_else(|e| e.to_string())
    );
    let r = p
        .raw_weapi(
            "/artist/albums/12138269",
            json!({"limit": 3, "offset": 0, "total": true}),
        )
        .await;
    println!(
        "artist albums: {}",
        r.map(|v| shape(&v, 2)).unwrap_or_else(|e| e.to_string())
    );
    let c = p.comments(id, 0, 3).await?;
    println!(
        "trait comments: total={} hot={} first={:?}",
        c.total,
        c.hot.len(),
        c.hot
            .first()
            .map(|x| (&x.user.nickname, x.liked_count, &x.location))
    );
    println!("trait red: {:?}", p.track_like_count(id).await?);
    println!(
        "trait artist albums: {}",
        p.artist_albums("12138269").await?.len()
    );
    Ok(())
}
