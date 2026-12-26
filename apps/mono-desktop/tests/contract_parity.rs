//! Integration tests for cross-platform contract parity, token sync, and
//! runtime-to-contract conversions.

use std::collections::HashSet;

use mono_contract::{
    CONTRACT_VERSION, CapabilitySupport, CoreEffect, CoreFeature, FeatureStatus,
    PlatformCapability, PlatformContract, ScreenId, tokens, verify_release_parity,
};
use mono_core::ProviderId;
use mono_runtime::preferences::{DEFAULT_ACCENT, MonoTheme};
use mono_runtime::state::{AppEvent, Route};

#[test]
fn runtime_and_contract_versions_match() {
    assert_eq!(mono_runtime::CONTRACT_VERSION, CONTRACT_VERSION);
}

#[test]
fn design_tokens_match_runtime_theme_defaults() {
    let shared = tokens::shared();
    assert_eq!(DEFAULT_ACCENT, shared.brand.accent);

    let theme = MonoTheme::default();
    assert_eq!(theme.accent, shared.brand.accent);
    assert_eq!(theme.radius, shared.radius.control_px);
    assert_eq!(theme.cover_radius, shared.radius.cover_px);
    assert_eq!(theme.font_size, shared.typography.base_font_size_px);
    assert_eq!(theme.lyric_font_size, shared.typography.lyric_font_size_px);
    assert_eq!(
        theme.lyric_scroll_stiffness,
        shared.motion.lyric_scroll_stiffness
    );
    assert_eq!(
        theme.scroll_smoothness,
        shared.motion.scroll_smoothness_secs
    );
    assert_eq!(
        theme.scroll_wheel_distance,
        shared.motion.scroll_wheel_distance
    );
}

#[test]
fn contract_enums_have_unique_entries_and_round_trip_json() {
    let screens: HashSet<_> = ScreenId::ALL.iter().copied().collect();
    assert_eq!(screens.len(), ScreenId::ALL.len());
    for &screen in ScreenId::ALL {
        let json = serde_json::to_string(&screen).unwrap();
        let back: ScreenId = serde_json::from_str(&json).unwrap();
        assert_eq!(back, screen);
    }

    let features: HashSet<_> = CoreFeature::ALL.iter().copied().collect();
    assert_eq!(features.len(), CoreFeature::ALL.len());
    for &feature in CoreFeature::ALL {
        let json = serde_json::to_string(&feature).unwrap();
        let back: CoreFeature = serde_json::from_str(&json).unwrap();
        assert_eq!(back, feature);
    }

    let caps: HashSet<_> = PlatformCapability::ALL.iter().copied().collect();
    assert_eq!(caps.len(), PlatformCapability::ALL.len());
    for &cap in PlatformCapability::ALL {
        let json = serde_json::to_string(&cap).unwrap();
        let back: PlatformCapability = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cap);
    }
}

#[test]
fn all_routes_map_to_expected_screen_ids() {
    let mapped = vec![
        Route::Home.screen_id(),
        Route::Daily(ProviderId::from_static("netease")).screen_id(),
        Route::Radio(ProviderId::from_static("netease")).screen_id(),
        Route::Playlist(ProviderId::from_static("netease"), "1".into()).screen_id(),
        Route::Charts.screen_id(),
        Route::Search("mono".into()).screen_id(),
        Route::Album(ProviderId::from_static("netease"), "2".into()).screen_id(),
        Route::Artist(ProviderId::from_static("netease"), "3".into()).screen_id(),
        Route::Playlists.screen_id(),
        Route::SavedAlbums.screen_id(),
        Route::FollowedArtists.screen_id(),
        Route::HybridPlaylist("h1".into()).screen_id(),
        Route::Recent.screen_id(),
    ];
    let set: HashSet<_> = mapped.into_iter().collect();
    let expected: HashSet<_> = ScreenId::ALL.iter().copied().collect();
    assert_eq!(set, expected);
}

#[test]
fn all_app_events_convert_to_serializable_core_effects() {
    let events = vec![
        AppEvent::Notify("hello".into()),
        AppEvent::Error("boom".into()),
        AppEvent::Navigated,
        AppEvent::LanguageChanged,
        AppEvent::SessionExpired(ProviderId::from_static("netease")),
        AppEvent::QuitForUpdate,
    ];
    for ev in events {
        let effect = ev.to_effect();
        let json = serde_json::to_string(&effect).unwrap();
        let round_trip: CoreEffect = serde_json::from_str(&json).unwrap();
        assert_eq!(round_trip, effect);
    }
}

#[test]
fn release_parity_gate_rejects_drift() {
    struct DriftedPlatform;
    impl PlatformContract for DriftedPlatform {
        fn platform_id(&self) -> &'static str {
            "drifted-test"
        }

        fn contract_version(&self) -> u32 {
            CONTRACT_VERSION + 1
        }

        fn feature_status(&self, feature: CoreFeature) -> FeatureStatus {
            match feature {
                CoreFeature::Charts => FeatureStatus::Pending {
                    reason: "not implemented yet".into(),
                },
                CoreFeature::Home
                | CoreFeature::Daily
                | CoreFeature::Radio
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
                PlatformCapability::SystemTray => CapabilitySupport::NotApplicable {
                    reason: "   ".into(),
                },
                PlatformCapability::GlobalHotkeys
                | PlatformCapability::DesktopLyricsOverlay
                | PlatformCapability::MiniPlayerWindow
                | PlatformCapability::WebViewLogin
                | PlatformCapability::AutoUpdate
                | PlatformCapability::ExclusiveAudioOutput
                | PlatformCapability::TvRemoteFocus
                | PlatformCapability::BackgroundMediaSession
                | PlatformCapability::HardwareGpuSurface => CapabilitySupport::Supported,
            }
        }
    }

    let errs = verify_release_parity(&DriftedPlatform).expect_err("drift must fail gate");
    assert_eq!(
        errs.len(),
        3,
        "expected version + feature + cap errors: {errs:?}"
    );
}
