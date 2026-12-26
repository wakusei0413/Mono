//! Music platforms as data. A platform describes itself in its `plugin.json`
//! ([`Platform`]); the app registers those at startup and never names one.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::hash::Hash;

use parking_lot::{Mutex, RwLock};
use rust_i18n::t;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

/// Identifies which music platform an item came from, by its key: the `id` of
/// the platform's `plugin.json`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProviderId(&'static str);

/// The keys that existed as an enum, in their order. Databases hold these
/// names, and older versions of Mono have to be able to read them.
const NAMED: [(&str, &str); 7] = [
    ("netease", "NetEase"),
    ("qqmusic", "QqMusic"),
    ("ytmusic", "YouTubeMusic"),
    ("spotify", "Spotify"),
    ("applemusic", "AppleMusic"),
    ("bilibili", "Bilibili"),
    ("local", "Local"),
];

/// More keys than any library mentions; they are kept until the app ends.
const MAX_KEYS: usize = 256;

impl ProviderId {
    /// Files on this device, the one platform that is part of the app.
    pub const LOCAL: Self = Self("local");

    /// The id of a platform known at compile time.
    pub const fn from_static(key: &'static str) -> Self {
        assert!(valid(key));
        Self(key)
    }

    /// Any well-formed key, whether or not that platform is available.
    pub fn from_key(key: &str) -> Option<Self> {
        static KEYS: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
        if let Some((known, _)) = NAMED.iter().find(|(k, _)| *k == key) {
            return Some(Self(known));
        }
        if !valid(key) {
            return None;
        }
        let mut keys = KEYS.lock();
        let keys = keys.get_or_insert_default();
        if let Some(known) = keys.get(key) {
            return Some(Self(known));
        }
        if keys.len() >= MAX_KEYS {
            return None;
        }
        let key: &'static str = String::leak(key.into());
        keys.insert(key);
        Some(Self(key))
    }

    /// The key of a platform this app offers.
    pub fn from_enabled_key(key: &str) -> Option<Self> {
        Self::from_key(key).filter(|id| id.enabled())
    }

    /// Stable machine key, used for file names and dev routes.
    pub const fn key(self) -> &'static str {
        self.0
    }

    /// Every platform of this app in display order, local files last.
    pub fn all_enabled() -> Vec<Self> {
        let online = PLATFORMS.read();
        let online = online.iter().filter(|r| r.enabled).map(|r| r.id);
        online.chain([Self::LOCAL]).collect()
    }

    pub fn enabled(self) -> bool {
        self == Self::LOCAL || PLATFORMS.read().iter().any(|r| r.enabled && r.id == self)
    }

    /// What the platform says about itself; nothing for local files and
    /// platforms this app doesn't know.
    pub fn platform(self) -> Option<&'static Platform> {
        let all = PLATFORMS.read();
        all.iter().find(|r| r.id == self).map(|r| r.platform)
    }

    pub fn name(self) -> Cow<'static, str> {
        if self == Self::LOCAL {
            return t!("provider.local.name");
        }
        self.platform()
            .and_then(|p| localized(&p.name))
            .unwrap_or(self.0)
            .into()
    }

    pub fn description(self) -> Cow<'static, str> {
        if self == Self::LOCAL {
            return t!("provider.local.description");
        }
        self.platform()
            .and_then(|p| localized(&p.description))
            .unwrap_or_default()
            .into()
    }

    /// Audio is played by the platform's own official player (DRM), so Mono
    /// has no say in the quality.
    pub fn official_player(self) -> bool {
        false
    }

    /// Brand-ish accent used for badges, as `0xRRGGBB`.
    pub fn color(self) -> u32 {
        self.platform()
            .and_then(|p| u32::from_str_radix(p.color.strip_prefix('#')?, 16).ok())
            .unwrap_or(0x6b7280)
    }

    /// See [`crate::MusicProvider::like_key`].
    pub fn like_key(self, track_id: &str) -> &str {
        self.platform().map_or(track_id, |p| p.like_key(track_id))
    }

    /// The track's page on the platform's website.
    pub fn track_url(self, track_id: &str) -> Option<String> {
        let platform = self.platform()?;
        let url = platform.track_url.as_deref()?;
        Some(
            url.replace("{id}", track_id)
                .replace("{key}", platform.like_key(track_id)),
        )
    }

    fn rank(self) -> usize {
        let named = NAMED.iter().position(|(k, _)| *k == self.0);
        // Unnamed ones between the online platforms and local files.
        named.map_or(2 * NAMED.len() - 3, |at| 2 * at)
    }
}

const fn valid(key: &str) -> bool {
    let bytes = key.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !matches!(bytes[i], b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_') {
            return false;
        }
        i += 1;
    }
    !bytes.is_empty() && bytes.len() <= 32
}

fn localized(texts: &BTreeMap<String, String>) -> Option<&str> {
    texts
        .get(&*rust_i18n::locale())
        .or_else(|| texts.get("en"))
        .or_else(|| texts.values().next())
        .map(String::as_str)
}

impl fmt::Debug for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl Ord for ProviderId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.rank(), self.0).cmp(&(other.rank(), other.0))
    }
}

impl PartialOrd for ProviderId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Serialize for ProviderId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let name = NAMED.iter().find(|(k, _)| *k == self.0);
        s.serialize_str(name.map_or(self.0, |(_, name)| name))
    }
}

impl<'de> Deserialize<'de> for ProviderId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = Cow::<str>::deserialize(d)?;
        let key = NAMED.iter().find(|(_, name)| *name == text);
        Self::from_key(key.map_or(&*text, |(key, _)| key))
            .ok_or_else(|| D::Error::custom(format!("invalid platform {text:?}")))
    }
}

/// The part of a `plugin.json` the app shows or acts on. What isn't there has
/// the default that suits an ordinary music platform.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Platform {
    /// Its key, e.g. `bilibili`: lower case, digits, `-` and `_`.
    pub id: String,
    /// By language (`zh-CN`, `en`).
    pub name: BTreeMap<String, String>,
    pub description: BTreeMap<String, String>,
    /// `#rrggbb`
    pub color: String,
    /// The logo as a one-coloured SVG with a 24×24 view box.
    pub icon: String,
    /// A track's web page; `{id}` is its id and `{key}` its like key.
    pub track_url: Option<String>,
    /// Package of the platform's own Android app, to confirm a sign-in there.
    pub android_app: Option<String>,

    /// Tracks are liked by what comes before this text in their id, for
    /// platforms that like a whole item for several tracks.
    pub like_key_until: Option<String>,
    /// Playlists of the user that can't be changed.
    pub fixed_playlists: Vec<String>,
    /// Charts open like ordinary playlists.
    pub charts_are_playlists: bool,
    /// An artist's tracks come in pages ([`crate::MusicProvider::artist_tracks`]).
    pub artist_pages: bool,
    /// Most results one search request may ask for.
    pub search_limit: Option<u32>,
    /// Has full recordings that can stand in for a track another platform
    /// can't play.
    pub substitutes: bool,
    /// Its lyrics are good enough for the same song on other platforms.
    pub lends_lyrics: bool,
    /// Look for lyrics on other platforms when it has none for a track.
    pub borrows_lyrics: bool,
    /// Its lyrics are subtitles, not to be replaced by a song's lyrics.
    pub lyrics_are_subtitles: bool,
}

impl Platform {
    pub fn localized_name(&self) -> &str {
        localized(&self.name).unwrap_or(&self.id)
    }

    pub fn localized_description(&self) -> &str {
        localized(&self.description).unwrap_or_default()
    }

    pub fn like_key<'a>(&self, track_id: &'a str) -> &'a str {
        self.like_key_until
            .as_deref()
            .and_then(|sep| track_id.split_once(sep))
            .map_or(track_id, |(key, _)| key)
    }
}

struct Registered {
    id: ProviderId,
    platform: &'static Platform,
    enabled: bool,
}

static PLATFORMS: RwLock<Vec<Registered>> = RwLock::new(Vec::new());

/// Make a platform known, in display order, or change what is known of it. One
/// that isn't `enabled` only lends its name to what the library still has of
/// it. `None` when the key is malformed or reserved.
pub fn register(platform: Platform, enabled: bool) -> Option<ProviderId> {
    let id = ProviderId::from_key(&platform.id)?;
    let mut all = PLATFORMS.write();
    if id == ProviderId::LOCAL {
        return None;
    }
    if let Some(known) = all.iter_mut().find(|r| r.id == id) {
        known.enabled = enabled;
        // Descriptions live forever, so an unchanged one isn't kept again.
        if *known.platform != platform {
            known.platform = Box::leak(Box::new(platform));
        }
        return Some(id);
    }
    all.push(Registered {
        id,
        platform: Box::leak(Box::new(platform)),
        enabled,
    });
    Some(id)
}

/// Stop offering a platform; its name stays known.
pub fn disable(id: ProviderId) {
    if let Some(known) = PLATFORMS.write().iter_mut().find(|r| r.id == id) {
        known.enabled = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_names_stay_readable() {
        for (key, name) in NAMED {
            let id = ProviderId::from_key(key).unwrap();
            assert_eq!(serde_json::to_string(&id).unwrap(), format!("\"{name}\""));
            for text in [key, name] {
                let read: ProviderId = serde_json::from_str(&format!("\"{text}\"")).unwrap();
                assert_eq!(read, id);
            }
        }
        let new: ProviderId = serde_json::from_str("\"some-radio\"").unwrap();
        assert_eq!(serde_json::to_string(&new).unwrap(), "\"some-radio\"");
        for bad in ["", "../x", "A B", "Some"] {
            assert!(ProviderId::from_key(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn new_platforms_sort_before_local_files() {
        let id = |key| ProviderId::from_key(key).unwrap();
        let mut all = [
            id("local"),
            id("zzz"),
            id("bilibili"),
            id("aaa"),
            id("netease"),
        ];
        all.sort();
        assert_eq!(
            all.map(ProviderId::key),
            ["netease", "bilibili", "aaa", "zzz", "local"]
        );
    }

    #[test]
    fn a_registered_platform_speaks_for_itself() {
        let json = r##"{"id":"test-platform","name":{"en":"Test","zh-CN":"测试"},"color":"#010203",
            "track_url":"https://x.test/{key}?p={id}","like_key_until":":"}"##;
        let id = register(serde_json::from_str(json).unwrap(), true).unwrap();
        assert!(id.enabled() && ProviderId::all_enabled().contains(&id));
        assert!(["Test", "测试"].contains(&&*id.name()));
        assert_eq!(id.color(), 0x010203);
        assert_eq!(id.like_key("a:b"), "a");
        assert_eq!(id.track_url("a:b").unwrap(), "https://x.test/a?p=a:b");
        let renamed = json.replace("Test", "New").replace("测试", "New");
        register(serde_json::from_str(&renamed).unwrap(), false).unwrap();
        assert!(id.name() == "New" && !id.enabled());
        register(serde_json::from_str(json).unwrap(), true).unwrap();
        disable(id);
        assert!(!id.enabled() && id.platform().is_some());
        assert!(register(Platform::default(), true).is_none());
        assert_eq!(ProviderId::from_key("nobody").unwrap().name(), "nobody");
    }
}
