//! What the Android app implements of the shared contract.

use mono_contract::{
    CONTRACT_VERSION, CapabilitySupport, CoreFeature, FeatureStatus, PlatformCapability,
    PlatformContract,
};

#[derive(Debug, Default, Clone, Copy)]
pub struct AndroidPlatform;

impl PlatformContract for AndroidPlatform {
    fn platform_id(&self) -> &'static str {
        "android-compose"
    }

    fn contract_version(&self) -> u32 {
        CONTRACT_VERSION
    }

    fn feature_status(&self, feature: CoreFeature) -> FeatureStatus {
        let pending = |reason: &'static str| FeatureStatus::Pending {
            reason: reason.into(),
        };
        match feature {
            CoreFeature::PlaybackControls
            | CoreFeature::Home
            | CoreFeature::Daily
            | CoreFeature::Radio
            | CoreFeature::Charts
            | CoreFeature::PlaylistDetail
            | CoreFeature::AlbumDetail
            | CoreFeature::ArtistDetail
            | CoreFeature::RecentHistory
            | CoreFeature::QueueManagement
            | CoreFeature::LyricsView
            | CoreFeature::Settings
            | CoreFeature::LocalLibrary
            | CoreFeature::HybridPlaylist
            | CoreFeature::Comments => FeatureStatus::Implemented,
            CoreFeature::Search
            | CoreFeature::LibraryPlaylists
            | CoreFeature::LibraryAlbums
            | CoreFeature::LibraryArtists => pending("only NetEase and Bilibili"),
            CoreFeature::AccountsAndLogin => pending("only NetEase and Bilibili"),
        }
    }

    fn capability_status(&self, capability: PlatformCapability) -> CapabilitySupport {
        let missing = |reason: &'static str| CapabilitySupport::NotApplicable {
            reason: reason.into(),
        };
        match capability {
            PlatformCapability::BackgroundMediaSession => CapabilitySupport::Supported,
            PlatformCapability::SystemTray => missing("phones have no system tray"),
            PlatformCapability::GlobalHotkeys => missing("media buttons go to the media session"),
            PlatformCapability::DesktopLyricsOverlay => missing("removed on every platform"),
            PlatformCapability::MiniPlayerWindow => missing("removed on every platform"),
            // To a USB DAC, from Android 14.
            PlatformCapability::ExclusiveAudioOutput => CapabilitySupport::Supported,
            PlatformCapability::TvRemoteFocus => missing("this is the phone app"),
            PlatformCapability::WebViewLogin => missing("not implemented yet"),
            PlatformCapability::AutoUpdate => missing("not implemented yet"),
            PlatformCapability::HardwareGpuSurface => CapabilitySupport::Supported,
        }
    }
}
