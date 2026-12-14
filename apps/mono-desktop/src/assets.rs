//! Asset source: Mono's own icons + the subset of Lucide icons we use + the
//! gpui-kit default component icons.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    LucideIcons,
    [
        SkipBack,
        SkipForward,
        Repeat,
        Repeat1,
        Shuffle,
        ListMusic,
        Volume,
        Volume1,
        Volume2,
        VolumeX,
        House,
        Users,
        Settings,
        Clock,
        Disc3,
        Library,
        Sparkles,
        LogOut,
        MicVocal,
        MessageSquare,
        Music,
        CirclePlay,
        QrCode,
        Trash,
        HardDrive,
        Folder,
        FolderOpen,
        FolderPlus,
        FolderTree,
        ChevronRight,
        ChevronDown,
        Activity,
        SlidersHorizontal,
        Info,
        FileText,
        RefreshCw,
        Pencil,
        Ellipsis,
        ListPlus,
        ExternalLink,
        Download,
        Radio,
        Moon,
        Timer,
        PictureInPicture2,
        Captions,
        Languages,
        Lock,
        LockOpen,
        Maximize2,
        Minus,
        Plus,
        X,
        Flame,
        RotateCcw,
        RotateCw,
    ]
);

const OWN: &[(&str, &[u8])] = &[
    (
        "brands/neteasecloudmusic.svg",
        include_bytes!("../assets/brands/neteasecloudmusic.svg"),
    ),
    (
        "brands/qqmusic.svg",
        include_bytes!("../assets/brands/qqmusic.svg"),
    ),
    (
        "brands/youtubemusic.svg",
        include_bytes!("../assets/brands/youtubemusic.svg"),
    ),
    (
        "brands/spotify.svg",
        include_bytes!("../assets/brands/spotify.svg"),
    ),
    (
        "brands/applemusic.svg",
        include_bytes!("../assets/brands/applemusic.svg"),
    ),
    (
        "brands/bilibili.svg",
        include_bytes!("../assets/brands/bilibili.svg"),
    ),
    (
        "icons/heart-fill.svg",
        include_bytes!("../assets/icons/heart-fill.svg"),
    ),
    (
        "icons/play-fill.svg",
        include_bytes!("../assets/icons/play-fill.svg"),
    ),
    (
        "icons/pause-fill.svg",
        include_bytes!("../assets/icons/pause-fill.svg"),
    ),
    (
        "icons/next-fill.svg",
        include_bytes!("../assets/icons/next-fill.svg"),
    ),
    (
        "icons/prev-fill.svg",
        include_bytes!("../assets/icons/prev-fill.svg"),
    ),
    (
        "icons/mono-logo.svg",
        include_bytes!("../assets/icons/mono-logo.svg"),
    ),
];

pub struct Assets;

#[test]
fn provider_panel_icons_are_available() {
    for name in ["users", "settings", "house", "plus", "trash", "ellipsis", "log-out"] {
        let path = format!("icons/{name}.svg");
        assert!(Assets.load(&path).unwrap().is_some_and(|data| !data.is_empty()), "missing {path}");
    }
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = OWN.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(found) = LucideIcons.load(path)? {
            return Ok(Some(found));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut out: Vec<SharedString> = OWN
            .iter()
            .map(|(p, _)| *p)
            .filter(|p| p.starts_with(path))
            .map(Into::into)
            .collect();
        out.extend(LucideIcons.list(path)?);
        out.extend(gpui_kit::assets::Assets.list(path)?);
        Ok(out)
    }
}

/// Own (non-Lucide) icons, rendered with `Icon::empty().path(..)`.
pub mod own {
    pub const HEART_FILL: &str = "icons/heart-fill.svg";
    pub const PLAY: &str = "icons/play-fill.svg";
    pub const PAUSE: &str = "icons/pause-fill.svg";
    pub const NEXT: &str = "icons/next-fill.svg";
    pub const PREV: &str = "icons/prev-fill.svg";
    pub const LOGO: &str = "icons/mono-logo.svg";
}
