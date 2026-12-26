//! The preinstalled NetEase plugin against the same code built natively.

use mono_core::{MusicProvider, PlaybackRoute, Quality, SearchKind};
use mono_plugin_host::{Mode, Packages, Plugin, PluginProvider};
use mono_provider_netease::NetEaseProvider;

const SESSION: &str = r#"{"MUSIC_U":"token","NMTID":"b","__csrf":"c","_ntes_nuid":"a"}"#;
const DEVICE: &str = r#"{"NMTID":"b","_ntes_nuid":"a"}"#;

fn load(mode: Mode) -> PluginProvider {
    PluginProvider::new(
        Plugin::load(&Packages::built().wasm("netease").unwrap(), mode, None).unwrap(),
    )
    .unwrap()
}

#[test]
fn sessions_and_the_device_match_native() {
    let native = NetEaseProvider::new();
    for mode in [Mode::Native, Mode::Interpreted] {
        let plugin = load(mode);
        assert_eq!(plugin.id(), native.id());
        assert_eq!(plugin.capabilities(), native.capabilities());
        for p in [&plugin as &dyn MusicProvider, &native] {
            assert!(!p.is_logged_in());
            p.import_session(SESSION);
            assert!(p.is_logged_in());
            assert_eq!(p.export_session().as_deref(), Some(SESSION));
            assert_eq!(p.device().as_deref(), Some(DEVICE));
            // Signing out keeps the device.
            p.logout();
            assert!(!p.is_logged_in());
            assert_eq!(p.export_session().as_deref(), Some(DEVICE));
        }
    }
}

#[test]
fn every_new_client_is_a_device_of_its_own() {
    let (a, b) = (load(Mode::Native), load(Mode::Native));
    assert!(a.device().unwrap().len() > DEVICE.len() + 40);
    assert_ne!(a.device(), b.device());
}

#[tokio::test]
#[ignore = "needs the network"]
async fn reads_public_data() {
    let plugin = load(Mode::Native);
    let (found, hot, charts, stream) = tokio::join!(
        plugin.search("晴天", SearchKind::Tracks, 0, 10),
        plugin.hot_searches(),
        plugin.charts(),
        plugin.stream("1901371647", Quality::Standard),
    );
    let PlaybackRoute::Stream(stream) = stream.unwrap() else {
        panic!("an address expected")
    };
    assert!(stream.url.starts_with("http"));
    assert!(!found.unwrap().is_empty());
    assert!(!hot.unwrap().is_empty());
    assert!(!charts.unwrap().is_empty());
}
