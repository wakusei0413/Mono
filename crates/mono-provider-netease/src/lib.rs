//! NetEase Cloud Music provider.
//!
//! All requests go straight from the user's device to NetEase (no proxy),
//! using the same `weapi` / `eapi` encryption the official clients use.

pub mod crypto;
mod parse;

use std::collections::BTreeMap;

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use mono_core::{
    AlbumSummary, ArtistSummary, Capabilities, Capability, Comment, CommentPage, HomeSection,
    LoginChallenge, LoginMethod, LoginStatus, Lyrics, MusicProvider, PlaybackRoute, Playlist,
    PlaylistSummary, ProviderCapabilities, ProviderId, QrImage, QrVariant, Quality, SearchKind,
    SearchPage, SearchResults, StreamSource, Track, UserProfile, now_ms, unsupported,
};
use parking_lot::Mutex;
use reqwest::header::{self, HeaderMap, HeaderValue};
use serde_json::{Value, json};

const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36 Edg/124.0.0.0";
const PC_UA: &str = "Mozilla/5.0 (Windows NT 10.0; WOW64) AppleWebKit/537.36 (KHTML, like Gecko) Safari/537.36 Chrome/91.0.4472.164 NeteaseMusicDesktop/3.0.18.203152";
const PC_APPVER: &str = "3.0.18.203152";

const LOGIN_METHODS: &[LoginMethod] = &[LoginMethod::Qr(QrVariant::App)];
const FEATURES: Capabilities = Capabilities::of(&[
    Capability::Home,
    Capability::Daily,
    Capability::UserPlaylists,
    Capability::LikedTracks,
    Capability::Like,
    Capability::SubscribePlaylist,
    Capability::SavedAlbums,
    Capability::FollowedArtists,
    Capability::Albums,
    Capability::Artists,
    Capability::ArtistAlbums,
    Capability::Lyrics,
    Capability::Qualities,
    Capability::Comments,
    Capability::CommentWrite,
    Capability::LikeCount,
]);

pub struct NetEaseProvider {
    http: reqwest::Client,
    cookies: Mutex<BTreeMap<String, String>>,
    /// Logged-in user id, cached by `current_user` (needed by some endpoints).
    user_id: Mutex<Option<String>>,
}

impl Default for NetEaseProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl NetEaseProvider {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .gzip(true)
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .expect("http client");
        let mut cookies = BTreeMap::new();
        cookies.insert("_ntes_nuid".into(), crypto::random_hex(32));
        cookies.insert("NMTID".into(), crypto::random_hex(16));
        Self {
            http,
            cookies: Mutex::new(cookies),
            user_id: Mutex::new(None),
        }
    }

    fn cookie(&self, name: &str) -> Option<String> {
        self.cookies.lock().get(name).cloned()
    }

    fn csrf(&self) -> String {
        self.cookie("__csrf").unwrap_or_default()
    }

    fn cookie_header(&self, extra: &[(&str, &str)]) -> String {
        let cookies = self.cookies.lock();
        let mut parts: Vec<String> = cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
        parts.push("__remember_me=true".into());
        for (k, v) in extra {
            parts.push(format!("{k}={v}"));
        }
        parts.join("; ")
    }

    fn absorb_cookies(&self, headers: &HeaderMap) {
        for value in headers.get_all(header::SET_COOKIE) {
            if let Ok(s) = value.to_str() {
                self.absorb_cookie_str(s);
            }
        }
    }

    /// Accepts both a single `Set-Cookie` value and the `cookie` string that
    /// the QR login response carries in its body (`a=1; Path=/; b=2; ...`).
    fn absorb_cookie_str(&self, s: &str) {
        let mut cookies = self.cookies.lock();
        for pair in s.split(';') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            if v.is_empty() || v == "deleted" {
                continue;
            }
            if matches!(
                k,
                "MUSIC_U" | "__csrf" | "NMTID" | "MUSIC_R_T" | "MUSIC_A_T"
            ) {
                log::debug!("cookie received: {k}");
                cookies.insert(k.to_string(), v.to_string());
            }
        }
    }

    async fn read_json(&self, resp: reqwest::Response) -> Result<Value> {
        self.absorb_cookies(resp.headers());
        let status = resp.status();
        let text = resp.text().await?;
        let v: Value = serde_json::from_str(&text).with_context(|| {
            format!("NetEase returned non-JSON ({status}): {}", truncate(&text))
        })?;
        Ok(v)
    }

    /// POST a weapi request. `path` is the part after `/weapi`, e.g. `/user/playlist`.
    async fn weapi(&self, path: &str, mut data: Value) -> Result<Value> {
        let csrf = self.csrf();
        if let Value::Object(map) = &mut data {
            map.insert("csrf_token".into(), Value::String(csrf.clone()));
        }
        let (params, enc_sec_key) = crypto::weapi(&data.to_string());
        let sep = if path.contains('?') { '&' } else { '?' };
        let url = format!("https://music.163.com/weapi{path}{sep}csrf_token={csrf}");
        let resp = self
            .http
            .post(url)
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://music.163.com")
            .header(header::COOKIE, self.cookie_header(&[("os", "pc")]))
            .form(&[("params", params), ("encSecKey", enc_sec_key)])
            .send()
            .await?;
        let v = self.read_json(resp).await?;
        check_code(&v, path)?;
        Ok(v)
    }

    /// POST an eapi request. `path` is the API path without prefix, e.g.
    /// `/song/enhance/player/url/v1`.
    async fn eapi(&self, path: &str, mut data: Value) -> Result<Value> {
        let csrf = self.csrf();
        let device_id = self.cookie("_ntes_nuid").unwrap_or_default();
        let request_id = format!(
            "{}_{:04}",
            chrono::Utc::now().timestamp_millis(),
            rand::random::<u16>() % 1000
        );
        let mut head: Vec<(&str, String)> = vec![
            (
                "osver",
                "Microsoft-Windows-10-Professional-build-19045-64bit".into(),
            ),
            ("deviceId", device_id),
            ("os", "pc".into()),
            ("appver", PC_APPVER.into()),
            ("versioncode", "140".into()),
            ("buildver", chrono::Utc::now().timestamp().to_string()),
            ("resolution", "1920x1080".into()),
            ("__csrf", csrf),
            ("channel", "netease".into()),
            ("requestId", request_id),
        ];
        if let Some(u) = self.cookie("MUSIC_U") {
            head.push(("MUSIC_U", u));
        }
        let header_obj: serde_json::Map<String, Value> = head
            .iter()
            .map(|(k, v)| (k.to_string(), Value::String(v.clone())))
            .collect();
        if let Value::Object(map) = &mut data {
            map.insert("header".into(), Value::Object(header_obj));
            map.insert("e_r".into(), Value::Bool(false));
        }
        let api_path = format!("/api{path}");
        let params = crypto::eapi(&api_path, &data.to_string());
        let cookie = head
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        let resp = self
            .http
            .post(format!("https://interface.music.163.com/eapi{path}"))
            .header(header::USER_AGENT, PC_UA)
            .header(header::REFERER, "https://music.163.com")
            .header(header::COOKIE, HeaderValue::from_str(&cookie)?)
            .form(&[("params", params)])
            .send()
            .await?;
        let v = self.read_json(resp).await?;
        check_code(&v, path)?;
        Ok(v)
    }

    /// Raw weapi call, for probing endpoints in examples/tests.
    #[doc(hidden)]
    pub async fn raw_weapi(&self, path: &str, data: Value) -> Result<Value> {
        self.weapi(path, data).await
    }

    /// Raw eapi call, for probing endpoints in examples/tests.
    #[doc(hidden)]
    pub async fn raw_eapi(&self, path: &str, data: Value) -> Result<Value> {
        self.eapi(path, data).await
    }

    /// Account-changing call: weapi first, falling back to the desktop eapi
    /// when weapi is rejected by risk control (-460 / -462).
    async fn write(&self, path: &str, data: Value) -> Result<Value> {
        match self.weapi(path, data.clone()).await {
            Err(e) if e.to_string().contains("-46") => {
                log::info!("{path}: weapi blocked, retrying via eapi");
                self.eapi(path, data).await
            }
            other => other,
        }
    }

    async fn song_details(&self, ids: &[String]) -> Result<Vec<Track>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(500) {
            let c: Vec<Value> = chunk.iter().map(|id| json!({ "id": id })).collect();
            let v = self
                .weapi(
                    "/v3/song/detail",
                    json!({ "c": Value::Array(c).to_string() }),
                )
                .await?;
            out.extend(parse::tracks(&v["songs"]));
        }
        Ok(out)
    }
}

fn truncate(s: &str) -> String {
    s.chars().take(200).collect()
}

fn check_code(v: &Value, path: &str) -> Result<()> {
    let code = v["code"].as_i64().unwrap_or(200);
    // QR login uses 800..=803 as status codes.
    if code == 200 || (800..=803).contains(&code) {
        return Ok(());
    }
    let msg = v["message"]
        .as_str()
        .or_else(|| v["msg"].as_str())
        .unwrap_or("未知错误");
    if code == 301 {
        bail!("需要登录 ({path})");
    }
    bail!("网易云接口错误 {code}: {msg} ({path})")
}

#[async_trait]
impl MusicProvider for NetEaseProvider {
    fn id(&self) -> ProviderId {
        ProviderId::NetEase
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            requires_login: true,
            login_methods: LOGIN_METHODS,
            features: FEATURES,
        }
    }

    fn export_session(&self) -> Option<String> {
        serde_json::to_string(&*self.cookies.lock()).ok()
    }

    fn import_session(&self, session: &str) {
        if let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(session) {
            self.cookies.lock().extend(map);
        }
    }

    fn is_logged_in(&self) -> bool {
        self.cookies.lock().contains_key("MUSIC_U")
    }

    fn logout(&self) {
        let mut c = self.cookies.lock();
        for k in ["MUSIC_U", "__csrf", "MUSIC_R_T", "MUSIC_A_T"] {
            c.remove(k);
        }
        *self.user_id.lock() = None;
    }

    async fn login_start(&self, method: LoginMethod) -> Result<LoginChallenge> {
        if method != LoginMethod::Qr(QrVariant::App) {
            return unsupported("该登录方式");
        }
        let v = self
            .eapi("/login/qrcode/unikey", json!({ "type": 3 }))
            .await?;
        let key = v["unikey"]
            .as_str()
            .ok_or_else(|| anyhow!("missing unikey"))?
            .to_string();
        Ok(LoginChallenge::Qr {
            image: QrImage::Text(format!("https://music.163.com/login?codekey={key}")),
            key,
        })
    }

    async fn login_poll(&self, challenge: &LoginChallenge) -> Result<LoginStatus> {
        let LoginChallenge::Qr { key, .. } = challenge else {
            return unsupported("该登录方式");
        };
        let v = self
            .eapi(
                "/login/qrcode/client/login",
                json!({ "key": key, "type": 3 }),
            )
            .await;
        let v = match v {
            Ok(v) => v,
            Err(e) => {
                log::warn!("qr login check failed: {e}");
                return Ok(LoginStatus::Failed(e.to_string()));
            }
        };
        let code = v["code"].as_i64().unwrap_or(0);
        log::info!("qr login status {code}");
        if code == 803 {
            if let Some(c) = v["cookie"].as_str() {
                self.absorb_cookie_str(c);
            }
            if !self.is_logged_in() {
                return Ok(LoginStatus::Failed(
                    "登录已确认，但未拿到登录凭据 (MUSIC_U)".into(),
                ));
            }
        }
        Ok(match code {
            800 => LoginStatus::Expired,
            801 => LoginStatus::Waiting,
            802 => LoginStatus::Scanned {
                nickname: v["nickname"].as_str().map(str::to_string),
            },
            803 => LoginStatus::Confirmed,
            c => LoginStatus::Failed(format!("{c}: {}", v["message"].as_str().unwrap_or(""))),
        })
    }

    async fn current_user(&self) -> Result<Option<UserProfile>> {
        if !self.is_logged_in() {
            return Ok(None);
        }
        let v = self.weapi("/w/nuser/account/get", json!({})).await?;
        let user = parse::user(&v["profile"]);
        *self.user_id.lock() = user.as_ref().map(|u| u.id.clone());
        Ok(user)
    }

    async fn home(&self) -> Result<Vec<HomeSection>> {
        let mut sections = Vec::new();
        let items = if self.is_logged_in() {
            sections.push(HomeSection::DailyHero {
                title: "每日推荐".into(),
                subtitle: "根据你的音乐口味生成，每天 6:00 更新".into(),
            });
            let v = self
                .weapi("/v1/discovery/recommend/resource", json!({}))
                .await?;
            parse::playlists(&v["recommend"])
        } else {
            let v = self
                .weapi(
                    "/personalized/playlist",
                    json!({ "limit": 30, "total": true, "n": 1000 }),
                )
                .await?;
            parse::playlists(&v["result"])
        };
        sections.push(HomeSection::PlaylistGrid {
            title: "推荐歌单".into(),
            items,
        });
        Ok(sections)
    }

    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        let v = self
            .weapi("/v3/discovery/recommend/songs", json!({}))
            .await?;
        Ok(parse::tracks(&v["data"]["dailySongs"]))
    }

    async fn user_playlists(&self, user_id: &str) -> Result<Vec<PlaylistSummary>> {
        let v = self
            .weapi(
                "/user/playlist",
                json!({ "uid": user_id, "limit": 1000, "offset": 0, "includeVideo": true }),
            )
            .await?;
        Ok(parse::playlists(&v["playlist"]))
    }

    async fn playlist(&self, id: &str) -> Result<Playlist> {
        let v = self
            .weapi(
                "/v6/playlist/detail",
                json!({ "id": id, "n": 100000, "s": 8 }),
            )
            .await?;
        let p = &v["playlist"];
        let summary = parse::playlist(p).ok_or_else(|| anyhow!("歌单不存在"))?;
        let mut tracks = parse::tracks(&p["tracks"]);
        let ids: Vec<String> = p["trackIds"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| parse::id(&t["id"])).collect())
            .unwrap_or_default();
        if ids.len() > tracks.len() {
            tracks = self.song_details(&ids).await?;
        }
        Ok(Playlist {
            summary,
            description: p["description"].as_str().map(str::to_string),
            tracks,
        })
    }

    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        offset: u32,
        limit: u32,
    ) -> Result<SearchPage> {
        let ty = match kind {
            SearchKind::Tracks => 1,
            SearchKind::Albums => 10,
            SearchKind::Artists => 100,
            SearchKind::Playlists => 1000,
        };
        // weapi `/cloudsearch/get/web` is rejected (50000005); the desktop
        // client's eapi endpoint works.
        let v = self
            .eapi(
                "/cloudsearch/pc",
                json!({ "s": keyword, "type": ty, "limit": limit, "offset": offset, "total": true }),
            )
            .await?;
        let r = &v["result"];
        let count = |k: &str| r[k].as_u64().unwrap_or(0);
        Ok(match kind {
            SearchKind::Tracks => SearchPage {
                total: count("songCount"),
                results: SearchResults::Tracks(parse::tracks(&r["songs"])),
            },
            SearchKind::Albums => SearchPage {
                total: count("albumCount"),
                results: SearchResults::Albums(parse::albums(&r["albums"])),
            },
            SearchKind::Artists => SearchPage {
                total: count("artistCount"),
                results: SearchResults::Artists(parse::artists(&r["artists"])),
            },
            SearchKind::Playlists => SearchPage {
                total: count("playlistCount"),
                results: SearchResults::Playlists(parse::playlists(&r["playlists"])),
            },
        })
    }

    async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        let v = self.weapi(&format!("/v1/album/{id}"), json!({})).await?;
        let album = parse::album(&v["album"]).ok_or_else(|| anyhow!("专辑不存在"))?;
        Ok((album, parse::tracks(&v["songs"])))
    }

    async fn artist(&self, id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        let v = self.weapi(&format!("/v1/artist/{id}"), json!({})).await?;
        let artist = parse::artist(&v["artist"]).ok_or_else(|| anyhow!("歌手不存在"))?;
        Ok((artist, parse::tracks(&v["hotSongs"])))
    }

    async fn artist_albums(&self, id: &str) -> Result<Vec<AlbumSummary>> {
        let v = self
            .weapi(
                &format!("/artist/albums/{id}"),
                json!({ "limit": 500, "offset": 0, "total": true }),
            )
            .await?;
        Ok(parse::albums(&v["hotAlbums"]))
    }

    async fn stream(&self, track_id: &str, quality: Quality) -> Result<PlaybackRoute> {
        let level = match quality {
            Quality::Standard => "standard",
            Quality::Higher => "exhigh",
            Quality::Lossless => "lossless",
            Quality::HiRes => "hires",
        };
        let v = self
            .eapi(
                "/song/enhance/player/url/v1",
                json!({ "ids": format!("[{track_id}]"), "level": level, "encodeType": "flac" }),
            )
            .await?;
        let d = &v["data"][0];
        let url = d["url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .ok_or_else(|| anyhow!("该歌曲暂无可用音源（可能需要会员或无版权）"))?;
        // `expi`: seconds the signed CDN URL stays valid (usually 1200).
        let expires_at = d["expi"]
            .as_u64()
            .filter(|&s| s > 0)
            .map(|s| now_ms() + s * 1000);
        Ok(PlaybackRoute::Stream(StreamSource {
            url: url.to_string(),
            expires_at,
            bitrate: d["br"].as_u64().unwrap_or(0),
            size: d["size"].as_u64().unwrap_or(0),
            format: d["type"].as_str().unwrap_or("mp3").to_lowercase(),
            trial: !d["freeTrialInfo"].is_null(),
            quality: match d["level"].as_str() {
                Some("standard") => Some(Quality::Standard),
                Some("higher" | "exhigh") => Some(Quality::Higher),
                Some("lossless") => Some(Quality::Lossless),
                Some("hires" | "jyeffect" | "sky" | "jymaster") => Some(Quality::HiRes),
                _ => None,
            },
            headers: Vec::new(),
            range_start_ms: None,
            range_end_ms: None,
        }))
    }

    async fn track_qualities(&self, track_id: &str) -> Result<Vec<Quality>> {
        let c = Value::Array(vec![json!({ "id": track_id })]).to_string();
        let v = self.weapi("/v3/song/detail", json!({ "c": c })).await?;
        // `plLevel`: the best level this account may play for this song.
        let max = match v["privileges"][0]["plLevel"].as_str().unwrap_or("none") {
            "standard" => Some(Quality::Standard),
            "higher" | "exhigh" => Some(Quality::Higher),
            "lossless" => Some(Quality::Lossless),
            "hires" | "jyeffect" | "sky" | "jymaster" => Some(Quality::HiRes),
            _ => None,
        };
        Ok(max.map(Quality::up_to).unwrap_or_default())
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let resp = self
            .http
            .get(format!(
                "https://music.163.com/api/song/lyric?id={track_id}&lv=-1&tv=-1&kv=-1"
            ))
            .header(header::USER_AGENT, WEB_UA)
            .header(header::REFERER, "https://music.163.com")
            .header(header::COOKIE, self.cookie_header(&[("os", "pc")]))
            .send()
            .await?;
        let v = self.read_json(resp).await?;
        let lrc = v["lrc"]["lyric"].as_str().unwrap_or_default();
        let tr = v["tlyric"]["lyric"]
            .as_str()
            .filter(|s| !s.trim().is_empty());
        Ok(Lyrics::from_lrc(lrc, tr))
    }

    async fn liked_track_ids(&self, user_id: &str) -> Result<Vec<String>> {
        let v = self
            .weapi("/song/like/get", json!({ "uid": user_id }))
            .await?;
        Ok(v["ids"]
            .as_array()
            .map(|a| a.iter().filter_map(parse::id).collect())
            .unwrap_or_default())
    }

    async fn set_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        // weapi `/radio/like` is rejected by risk control (-460); the desktop
        // client's eapi `/song/like` works and needs the user id.
        let cached = self.user_id.lock().clone();
        let uid = match cached {
            Some(uid) => uid,
            None => self
                .current_user()
                .await?
                .map(|u| u.id)
                .ok_or_else(|| anyhow!("需要登录"))?,
        };
        self.eapi(
            "/song/like",
            json!({ "trackId": track_id, "userid": uid, "like": liked }),
        )
        .await?;
        Ok(())
    }

    async fn set_playlist_subscribed(&self, playlist_id: &str, subscribed: bool) -> Result<()> {
        let action = if subscribed {
            "subscribe"
        } else {
            "unsubscribe"
        };
        self.write(&format!("/playlist/{action}"), json!({ "id": playlist_id }))
            .await?;
        Ok(())
    }

    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        let v = self
            .weapi(
                "/album/sublist",
                json!({ "limit": 1000, "offset": 0, "total": true }),
            )
            .await?;
        Ok(parse::albums(&v["data"]))
    }

    async fn set_album_saved(&self, album_id: &str, saved: bool) -> Result<()> {
        let action = if saved { "sub" } else { "unsub" };
        self.write(&format!("/album/{action}"), json!({ "id": album_id }))
            .await?;
        Ok(())
    }

    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        let v = self
            .weapi(
                "/artist/sublist",
                json!({ "limit": 1000, "offset": 0, "total": true }),
            )
            .await?;
        Ok(parse::artists(&v["data"]))
    }

    async fn set_artist_followed(&self, artist_id: &str, followed: bool) -> Result<()> {
        let action = if followed { "sub" } else { "unsub" };
        self.write(
            &format!("/artist/{action}"),
            json!({ "artistId": artist_id, "artistIds": format!("[{artist_id}]") }),
        )
        .await?;
        Ok(())
    }

    async fn track_like_count(&self, track_id: &str) -> Result<(u64, String)> {
        let v = self
            .weapi("/song/red/count", json!({ "songId": track_id }))
            .await?;
        let count = v["data"]["count"].as_u64().unwrap_or(0);
        let desc = v["data"]["countDesc"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| mono_core::format_compact(count));
        Ok((count, desc))
    }

    async fn comments(&self, track_id: &str, offset: u32, limit: u32) -> Result<CommentPage> {
        let v = self
            .weapi(
                &format!("/v1/resource/comments/R_SO_4_{track_id}"),
                json!({ "rid": track_id, "limit": limit, "offset": offset, "beforeTime": 0 }),
            )
            .await?;
        Ok(CommentPage {
            total: v["total"].as_u64().unwrap_or(0),
            hot: if offset == 0 {
                parse::comments(&v["hotComments"])
            } else {
                Vec::new()
            },
            comments: parse::comments(&v["comments"]),
            has_more: v["more"].as_bool().unwrap_or(false),
        })
    }

    async fn set_comment_liked(&self, track_id: &str, comment_id: &str, liked: bool) -> Result<()> {
        let action = if liked { "like" } else { "unlike" };
        self.write(
            &format!("/v1/comment/{action}"),
            json!({ "threadId": format!("R_SO_4_{track_id}"), "commentId": comment_id }),
        )
        .await?;
        Ok(())
    }

    async fn post_comment(&self, track_id: &str, content: &str) -> Result<Comment> {
        let v = self
            .write(
                "/resource/comments/add",
                json!({ "threadId": format!("R_SO_4_{track_id}"), "content": content }),
            )
            .await?;
        parse::comment(&v["comment"]).ok_or_else(|| anyhow!("评论发布失败"))
    }
}
