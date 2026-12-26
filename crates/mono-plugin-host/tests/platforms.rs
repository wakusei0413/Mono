//! The preinstalled plugins whose sessions are plain JSON, against the same code
//! built natively.

use mono_core::{MusicProvider, SearchKind};
use mono_plugin_host::{Mode, Packages, Plugin, PluginProvider};
use mono_provider_applemusic::AppleMusicProvider;
use mono_provider_qqmusic::QqMusicProvider;
use mono_provider_ytmusic::YouTubeMusicProvider;

const QQ: &str = r#"{"musicid":7,"musickey":"Q_H_L_key","login_type":2}"#;
const YT: &str = r#"{"cookie":"SAPISID=a; __Secure-3PAPISID=b","auth_user":"0"}"#;
const APPLE: &str = r#"{"media_user_token":"token"}"#;

fn load(wasm: &[u8]) -> PluginProvider {
    PluginProvider::new(Plugin::load(wasm, Mode::Native, None).unwrap()).unwrap()
}

fn compare(wasm: &[u8], native: &dyn MusicProvider, session: &str) {
    let plugin = load(wasm);
    assert_eq!(plugin.id(), native.id());
    assert_eq!(plugin.capabilities(), native.capabilities());
    for p in [&plugin as &dyn MusicProvider, native] {
        assert!(!p.is_logged_in());
        p.import_session(session);
        assert!(p.is_logged_in());
    }
    assert!(native.export_session().is_some());
    assert_eq!(plugin.export_session(), native.export_session());
    plugin.logout();
    assert!(!plugin.is_logged_in());
}

#[test]
fn qqmusic_matches_native() {
    compare(
        &Packages::built().wasm("qqmusic").unwrap(),
        &QqMusicProvider::new(),
        QQ,
    );
}

#[test]
fn ytmusic_matches_native() {
    compare(
        &Packages::built().wasm("ytmusic").unwrap(),
        &YouTubeMusicProvider::new(),
        YT,
    );
}

#[test]
fn applemusic_matches_native() {
    compare(
        &Packages::built().wasm("applemusic").unwrap(),
        &AppleMusicProvider::new(),
        APPLE,
    );
}

async fn finds_songs(wasm: &[u8]) {
    let found = load(wasm).search("晴天", SearchKind::Tracks, 0, 10).await;
    assert!(!found.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "needs the network"]
async fn qqmusic_finds_songs() {
    finds_songs(&Packages::built().wasm("qqmusic").unwrap()).await;
}

#[tokio::test]
#[ignore = "needs the network"]
async fn ytmusic_finds_songs() {
    finds_songs(&Packages::built().wasm("ytmusic").unwrap()).await;
}

#[tokio::test]
#[ignore = "needs the network"]
async fn applemusic_finds_songs() {
    finds_songs(&Packages::built().wasm("applemusic").unwrap()).await;
}
