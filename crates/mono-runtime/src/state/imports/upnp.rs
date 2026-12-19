use anyhow::{Context, Result, ensure};
use reqwest::{Client, Url};
use roxmltree::{Document, Node};
use std::{
    collections::{HashSet, VecDeque},
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

struct PartGuard(Option<PathBuf>);
impl PartGuard {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }
    fn disarm(&mut self) {
        self.0 = None;
    }
}
impl Drop for PartGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn field<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.has_tag_name(name))?
        .text()
        .map(str::trim)
}
fn resolve(base: &Url, path: &str) -> Result<Url> {
    let url = base.join(path)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host() == base.host()
            && url.username().is_empty()
            && url.password().is_none(),
        "Invalid media server address"
    );
    Ok(url)
}
async fn xml(req: reqwest::RequestBuilder) -> Result<String> {
    let mut res = req.send().await?.error_for_status()?;
    let mut data = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        ensure!(data.len() + chunk.len() <= 4 * 1024 * 1024, "XML too large");
        data.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8(data)?)
}
fn extension(res: Node<'_, '_>) -> Option<&'static str> {
    match res.attribute("protocolInfo")?.split(':').nth(2)? {
        "audio/mpeg" => Some("mp3"),
        "audio/flac" | "audio/x-flac" => Some("flac"),
        "audio/wav" | "audio/x-wav" => Some("wav"),
        "audio/mp4" => Some("m4a"),
        "audio/ogg" => Some("ogg"),
        _ => None,
    }
}
pub(super) async fn import(address: &str, dir: &Path) -> Result<usize> {
    let base = Url::parse(address)?;
    resolve(&base, "")?;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(120))
        .build()?;
    let description = xml(client.get(base.clone())).await?;
    let doc = Document::parse(&description)?;
    let base = resolve(&base, field(doc.root_element(), "URLBase").unwrap_or(""))?;
    let (kind, control) = doc
        .descendants()
        .filter(|n| n.has_tag_name("service"))
        .find_map(|n| {
            let kind = field(n, "serviceType")?;
            kind.strip_prefix("urn:schemas-upnp-org:service:ContentDirectory:")?
                .parse::<u16>()
                .ok()?;
            Some((kind, field(n, "controlURL")?))
        })
        .context("Missing UPnP ContentDirectory")?;
    let control = resolve(&base, control)?;
    let mut queue = VecDeque::from([("0".to_string(), 0usize)]);
    let mut seen = HashSet::from(["0".to_string()]);
    let mut files = HashSet::new();
    let mut remaining = 8u64 << 30;
    let mut pages = 0;
    while let Some((id, start)) = queue.pop_front() {
        pages += 1;
        ensure!(pages <= 1000, "UPnP directory limit reached");
        let escaped = id
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let body = format!(
            r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:Browse xmlns:u="{kind}"><ObjectID>{escaped}</ObjectID><BrowseFlag>BrowseDirectChildren</BrowseFlag><Filter>*</Filter><StartingIndex>{start}</StartingIndex><RequestedCount>100</RequestedCount><SortCriteria/></u:Browse></s:Body></s:Envelope>"#
        );
        let page = xml(client
            .post(control.clone())
            .header("Content-Type", "text/xml; charset=utf-8")
            .header("SOAPAction", format!("\"{kind}#Browse\""))
            .body(body))
        .await?;
        let response = Document::parse(&page)?;
        let browse = response
            .descendants()
            .find(|n| n.has_tag_name("BrowseResponse"))
            .context("Missing BrowseResponse")?;
        let returned = field(browse, "NumberReturned")
            .context("Missing NumberReturned")?
            .parse::<usize>()?;
        let total = field(browse, "TotalMatches")
            .context("Missing TotalMatches")?
            .parse::<usize>()?;
        if returned == 0 {
            continue;
        }
        let next = start.checked_add(returned).context("Invalid page")?;
        if next < total {
            queue.push_back((id, next));
        }
        let didl = Document::parse(field(browse, "Result").context("Missing DIDL")?)?;
        for node in didl.root_element().children() {
            if node.has_tag_name("container")
                && let Some(key) = node.attribute("id")
                && seen.insert(key.to_string())
            {
                ensure!(seen.len() <= 1000, "Too many containers");
                queue.push_back((key.to_string(), 0));
            }
            if !node.has_tag_name("item") {
                continue;
            }
            let Some((url, ext)) = node
                .children()
                .filter(|n| n.has_tag_name("res"))
                .find_map(|n| Some((resolve(&base, n.text()?.trim()).ok()?, extension(n)?)))
            else {
                continue;
            };
            if !files.insert(url.clone()) {
                continue;
            }
            ensure!(files.len() <= 500, "Track limit reached");
            let title: String = field(node, "title")
                .unwrap_or("Audio")
                .chars()
                .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
                .take(48)
                .collect();
            let path = dir.join(format!("{:04} {title}.{ext}", files.len()));
            let mut res = client.get(url).send().await?.error_for_status()?;
            let tmp = path.with_extension("part");
            let mut guard = PartGuard::new(tmp.clone());
            let mut file = tokio::task::spawn_blocking({
                let tmp = tmp.clone();
                move || std::fs::File::create_new(tmp)
            })
            .await??;
            while let Some(chunk) = res.chunk().await? {
                remaining = remaining
                    .checked_sub(chunk.len() as u64)
                    .context("8 GiB limit reached")?;
                file = tokio::task::spawn_blocking(move || -> Result<std::fs::File> {
                    file.write_all(&chunk)?;
                    Ok(file)
                })
                .await??;
            }
            let len = tokio::task::spawn_blocking(move || -> Result<u64> {
                Ok(file.metadata()?.len())
            })
            .await??;
            ensure!(len > 0, "Empty audio file");
            tokio::task::spawn_blocking(move || std::fs::rename(tmp, path)).await??;
            guard.disarm();
        }
    }
    Ok(files.len())
}

#[tokio::test]
async fn browses_server_and_saves_one_resource() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/desc", listener.local_addr().unwrap());
    assert!(resolve(&Url::parse(&base).unwrap(), "http://example.org/song").is_err());
    let server = tokio::spawn(async move {
        for (route, body) in [
            (
                "GET /desc",
                "<root><service><serviceType>urn:schemas-upnp-org:service:ContentDirectory:1</serviceType><controlURL>/control</controlURL></service></root>",
            ),
            (
                "POST /control",
                r#"<BrowseResponse><NumberReturned>1</NumberReturned><TotalMatches>1</TotalMatches><Result><![CDATA[<DIDL-Lite><item><title>Tone</title><res protocolInfo="http-get:*:audio/flac:*">/tone</res></item></DIDL-Lite>]]></Result></BrowseResponse>"#,
            ),
            ("GET /tone", "fLaC"),
        ] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            assert!(buf[..n].starts_with(route.as_bytes()));
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
    });
    let dir = std::env::temp_dir().join(format!("mono-upnp-{}", mono_core::now_ms()));
    std::fs::create_dir(&dir).unwrap();
    assert_eq!(import(&base, &dir).await.unwrap(), 1);
    server.await.unwrap();
    let path = dir.join("0001 Tone.flac");
    assert_eq!(std::fs::read(&path).unwrap(), b"fLaC");
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
