//! Print the shape of a few endpoints: `cargo run -p mono-provider-netease --example probe`
use mono_provider_netease::NetEaseProvider;
use serde_json::{Value, json};

fn shape(v: &Value, depth: usize) -> String {
    match v {
        Value::Object(m) if depth > 0 => format!(
            "{{{}}}",
            m.iter()
                .take(14)
                .map(|(k, v)| format!("{k}: {}", shape(v, depth - 1)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Array(a) if depth > 0 => format!(
            "[{} x {}]",
            a.len(),
            a.first().map(|x| shape(x, depth - 1)).unwrap_or_default()
        ),
        Value::String(s) => format!("{:?}", s.chars().take(30).collect::<String>()),
        other => other.to_string().chars().take(30).collect(),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let p = NetEaseProvider::new();
    for t in [1, 10, 100, 1000] {
        let v = p
            .raw_eapi(
                "/cloudsearch/pc",
                json!({"s": "你", "type": t, "limit": 2, "offset": 0, "total": true}),
            )
            .await?;
        println!("type {t}: {}\n", shape(&v["result"], 3));
    }
    let v = p.raw_weapi("/v1/album/34720827", json!({})).await;
    println!(
        "album: {}\n",
        v.map(|v| shape(&v, 2)).unwrap_or_else(|e| e.to_string())
    );
    let v = p.raw_weapi("/v1/artist/6452", json!({})).await;
    println!(
        "artist: {}\n",
        v.map(|v| shape(&v, 2)).unwrap_or_else(|e| e.to_string())
    );
    Ok(())
}
