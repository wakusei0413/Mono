//! Desktop GPUI frontend implementation of the cross-platform `mono-contract`.
//!
//! Matches on [`CoreFeature`] and [`PlatformCapability`] are intentionally
//! exhaustive (no `_` wildcard) so adding any feature or capability in
//! `mono-contract` immediately fails compilation here until handled.

use mono_contract::{
    CONTRACT_VERSION, CapabilitySupport, CoreFeature, FeatureStatus, PlatformCapability,
    PlatformContract,
};

#[derive(Debug, Default, Clone, Copy)]
pub struct DesktopPlatform;

impl PlatformContract for DesktopPlatform {
    fn platform_id(&self) -> &'static str {
        "desktop-gpui"
    }

    fn contract_version(&self) -> u32 {
        CONTRACT_VERSION
    }

    fn feature_status(&self, feature: CoreFeature) -> FeatureStatus {
        match feature {
            CoreFeature::Home
            | CoreFeature::Daily
            | CoreFeature::Radio
            | CoreFeature::Charts
            | CoreFeature::Search
            | CoreFeature::PlaylistDetail
            | CoreFeature::AlbumDetail
            | CoreFeature::ArtistDetail
            | CoreFeature::LibraryPlaylists
            | CoreFeature::LibraryAlbums
            | CoreFeature::LibraryArtists
            | CoreFeature::HybridPlaylist
            | CoreFeature::RecentHistory
            | CoreFeature::PlaybackControls
            | CoreFeature::QueueManagement
            | CoreFeature::LyricsView
            | CoreFeature::Comments
            | CoreFeature::AccountsAndLogin
            | CoreFeature::Settings
            | CoreFeature::LocalLibrary => FeatureStatus::Implemented,
        }
    }

    fn capability_status(&self, capability: PlatformCapability) -> CapabilitySupport {
        match capability {
            PlatformCapability::SystemTray => CapabilitySupport::Supported,
            PlatformCapability::GlobalHotkeys => CapabilitySupport::Supported,
            PlatformCapability::DesktopLyricsOverlay => CapabilitySupport::NotApplicable {
                reason: "desktop lyrics overlay has been removed".into(),
            },
            PlatformCapability::MiniPlayerWindow => CapabilitySupport::NotApplicable {
                reason: "mini player window has been removed".into(),
            },
            PlatformCapability::WebViewLogin => CapabilitySupport::Supported,
            PlatformCapability::AutoUpdate => CapabilitySupport::Supported,
            PlatformCapability::ExclusiveAudioOutput => CapabilitySupport::Supported,
            PlatformCapability::TvRemoteFocus => CapabilitySupport::NotApplicable {
                reason: "desktop uses mouse, keyboard shortcuts, and touchscreen input".into(),
            },
            PlatformCapability::BackgroundMediaSession => CapabilitySupport::Supported,
            PlatformCapability::HardwareGpuSurface => CapabilitySupport::Supported,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DesktopPlatform;
    use mono_contract::{CONTRACT_VERSION, ManifestReport, verify_release_parity};

    #[test]
    fn desktop_platform_satisfies_release_parity() {
        verify_release_parity(&DesktopPlatform).unwrap_or_else(|errs| {
            panic!("desktop contract parity failed:\n{}", errs.join("\n"));
        });
        let report = ManifestReport::from_platform(&DesktopPlatform);
        assert_eq!(report.contract_version, CONTRACT_VERSION);
        assert_eq!(report.platform_id, "desktop-gpui");
    }
}
