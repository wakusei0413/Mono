//! Cross-platform contract shared by every Mono frontend shell.
//!
//! Architecture:
//! - Unified Rust core (`mono-core`, `mono-runtime`, `mono-audio`, providers)
//!   owns domain logic, persistence, streaming, and state machines.
//! - Each platform implements its own thin native UI shell (GPUI on desktop,
//!   SwiftUI on iOS/tvOS, Compose on Android/Android TV) while reusing shared
//!   assets (`design/tokens.json`, locales, icons) and optional GPU shader
//!   surfaces (`mono-fx`).
//! - Every shell implements [`PlatformContract`] with **exhaustive** matches on
//!   [`CoreFeature`] and [`PlatformCapability`] (no `_` wildcard), so adding a
//!   core feature, screen, or platform capability breaks compilation on every
//!   frontend until it is explicitly implemented or marked not applicable.

pub mod tokens;

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

/// Monotonic contract version shared across core and all frontend shells.
///
/// Bump this whenever a breaking change is made to [`CoreFeature`],
/// [`ScreenId`], [`PlatformCapability`], [`CoreEffect`], or shared token schema.
pub const CONTRACT_VERSION: u32 = 1;

/// Closed set of screens every full Mono client maps to a route or view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenId {
    Home,
    Daily,
    Radio,
    Playlist,
    Charts,
    Search,
    Album,
    Artist,
    Playlists,
    SavedAlbums,
    FollowedArtists,
    HybridPlaylist,
    Recent,
}

impl ScreenId {
    pub const ALL: &'static [ScreenId] = &[
        Self::Home,
        Self::Daily,
        Self::Radio,
        Self::Playlist,
        Self::Charts,
        Self::Search,
        Self::Album,
        Self::Artist,
        Self::Playlists,
        Self::SavedAlbums,
        Self::FollowedArtists,
        Self::HybridPlaylist,
        Self::Recent,
    ];
}

/// Core product features that **every** full client must implement.
///
/// Adding a variant here intentionally fails compilation on every frontend
/// implementing [`PlatformContract`] until parity is restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreFeature {
    Home,
    Daily,
    Radio,
    Charts,
    Search,
    PlaylistDetail,
    AlbumDetail,
    ArtistDetail,
    LibraryPlaylists,
    LibraryAlbums,
    LibraryArtists,
    HybridPlaylist,
    RecentHistory,
    PlaybackControls,
    QueueManagement,
    LyricsView,
    Comments,
    AccountsAndLogin,
    Settings,
    LocalLibrary,
}

impl CoreFeature {
    pub const ALL: &'static [CoreFeature] = &[
        Self::Home,
        Self::Daily,
        Self::Radio,
        Self::Charts,
        Self::Search,
        Self::PlaylistDetail,
        Self::AlbumDetail,
        Self::ArtistDetail,
        Self::LibraryPlaylists,
        Self::LibraryAlbums,
        Self::LibraryArtists,
        Self::HybridPlaylist,
        Self::RecentHistory,
        Self::PlaybackControls,
        Self::QueueManagement,
        Self::LyricsView,
        Self::Comments,
        Self::AccountsAndLogin,
        Self::Settings,
        Self::LocalLibrary,
    ];
}

/// Optional or OS-specific capabilities. Every frontend must still explicitly
/// declare whether each capability is [`CapabilitySupport::Supported`] or
/// [`CapabilitySupport::NotApplicable`] so nothing is silently forgotten.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformCapability {
    SystemTray,
    GlobalHotkeys,
    DesktopLyricsOverlay,
    MiniPlayerWindow,
    WebViewLogin,
    AutoUpdate,
    ExclusiveAudioOutput,
    TvRemoteFocus,
    BackgroundMediaSession,
    HardwareGpuSurface,
}

impl PlatformCapability {
    pub const ALL: &'static [PlatformCapability] = &[
        Self::SystemTray,
        Self::GlobalHotkeys,
        Self::DesktopLyricsOverlay,
        Self::MiniPlayerWindow,
        Self::WebViewLogin,
        Self::AutoUpdate,
        Self::ExclusiveAudioOutput,
        Self::TvRemoteFocus,
        Self::BackgroundMediaSession,
        Self::HardwareGpuSurface,
    ];
}

/// Implementation status for a required [`CoreFeature`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FeatureStatus {
    Implemented,
    /// Temporary opt-out during bring-up; parity gates reject this for release.
    Pending {
        reason: Cow<'static, str>,
    },
}

/// Explicit declaration for a [`PlatformCapability`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CapabilitySupport {
    Supported,
    NotApplicable { reason: Cow<'static, str> },
}

/// Closed set of side effects emitted by the unified Rust core to a shell.
///
/// Frontends should match this exhaustively (no wildcard `_` / `default`) so
/// newly introduced core effects break compilation until handled everywhere.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreEffect {
    Notify { message: String },
    Error { message: String },
    Navigated,
    LanguageChanged,
    SessionExpired { provider_key: String },
    QuitForUpdate,
}

/// Compile-time parity manifest implemented by every Mono frontend shell.
pub trait PlatformContract {
    /// Human-readable platform identifier (e.g. `"desktop-gpui"`, `"ios-swiftui"`).
    fn platform_id(&self) -> &'static str;

    /// The [`CONTRACT_VERSION`] this shell was compiled against.
    fn contract_version(&self) -> u32;

    /// Must match every [`CoreFeature`] exhaustively without a wildcard arm.
    fn feature_status(&self, feature: CoreFeature) -> FeatureStatus;

    /// Must match every [`PlatformCapability`] exhaustively without a wildcard arm.
    fn capability_status(&self, capability: PlatformCapability) -> CapabilitySupport;
}

/// Validate that a frontend manifest satisfies strict release parity.
pub fn verify_release_parity<P: PlatformContract>(platform: &P) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    let id = platform.platform_id();

    if platform.contract_version() != CONTRACT_VERSION {
        errors.push(format!(
            "{id}: contract version mismatch (expected {CONTRACT_VERSION}, got {})",
            platform.contract_version()
        ));
    }

    for &feature in CoreFeature::ALL {
        if let FeatureStatus::Pending { reason } = platform.feature_status(feature) {
            errors.push(format!(
                "{id}: core feature {feature:?} is still pending ({reason})"
            ));
        }
    }

    for &cap in PlatformCapability::ALL {
        if let CapabilitySupport::NotApplicable { reason } = platform.capability_status(cap)
            && reason.trim().is_empty()
        {
            errors.push(format!(
                "{id}: capability {cap:?} marked NotApplicable with empty reason"
            ));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Structured manifest snapshot useful for CI release gates and cross-repo checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestReport {
    pub platform_id: String,
    pub contract_version: u32,
    pub features: Vec<(CoreFeature, FeatureStatus)>,
    pub capabilities: Vec<(PlatformCapability, CapabilitySupport)>,
}

impl ManifestReport {
    pub fn from_platform<P: PlatformContract>(platform: &P) -> Self {
        Self {
            platform_id: platform.platform_id().to_string(),
            contract_version: platform.contract_version(),
            features: CoreFeature::ALL
                .iter()
                .map(|&f| (f, platform.feature_status(f)))
                .collect(),
            capabilities: PlatformCapability::ALL
                .iter()
                .map(|&c| (c, platform.capability_status(c)))
                .collect(),
        }
    }
}
