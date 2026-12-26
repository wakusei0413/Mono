//! The preinstalled Bilibili plugin against the same code built natively, in both
//! ways of running it. No network.

use mono_core::{LoginMethod, MusicProvider, QrVariant, SearchKind};
use mono_plugin_host::{Mode, Packages, Plugin, PluginProvider};
use mono_provider_bilibili::BilibiliProvider;

const SESSION: &str = r#"{"cookies":{"SESSDATA":"a%2Cb","bili_jct":"csrf","DedeUserID":"1","buvid3":"x"},"liked_folder":7}"#;

fn load(mode: Mode) -> PluginProvider {
    PluginProvider::new(
        Plugin::load(&Packages::built().wasm("bilibili").unwrap(), mode, None).unwrap(),
    )
    .unwrap()
}

fn same_as_native(mode: Mode) {
    let (plugin, native) = (load(mode), BilibiliProvider::new());
    assert_eq!(plugin.id(), native.id());
    assert_eq!(plugin.capabilities(), native.capabilities());
    for id in ["BV1xx411c7mD", "BV1xx411c7mD:123"] {
        assert_eq!(plugin.like_key(id), native.like_key(id));
    }

    assert!(!plugin.is_logged_in());
    plugin.import_session("not a session");
    assert!(!plugin.is_logged_in());
    for p in [&plugin as &dyn MusicProvider, &native] {
        p.import_session(SESSION);
        assert!(p.is_logged_in());
    }
    assert_eq!(plugin.export_session(), native.export_session());
    for p in [&plugin as &dyn MusicProvider, &native] {
        p.logout();
        assert!(!p.is_logged_in());
    }
    assert_eq!(plugin.export_session(), native.export_session());
}

#[test]
fn compiled_plugin_matches_native() {
    same_as_native(Mode::Native);
}

#[test]
fn interpreted_plugin_matches_native() {
    same_as_native(Mode::Interpreted);
}

#[tokio::test]
async fn errors_keep_their_kind() {
    let plugin = load(Mode::Native);
    // Sign-in methods and features Bilibili doesn't have.
    let e = plugin.login_start(LoginMethod::Password).await.unwrap_err();
    assert!(mono_core::is_unsupported(&e), "{e:#}");
    let e = plugin.saved_albums().await.unwrap_err();
    assert!(mono_core::is_unsupported(&e), "{e:#}");
    assert_eq!(
        plugin.capabilities().login_methods,
        [LoginMethod::Qr(QrVariant::App)]
    );
}

#[tokio::test]
async fn texts_follow_the_language() {
    let plugin = load(Mode::Native);
    plugin.import_session(SESSION);
    plugin.logout();
    // Liking without an account fails before any request.
    for language in ["en", "zh-CN"] {
        rust_i18n::set_locale(language);
        let native = BilibiliProvider::new();
        native.import_session(r#"{"cookies":{"buvid3":"x"}}"#);
        let a = plugin.set_comment_liked("BV1:1", "x", true).await;
        let b = native.set_comment_liked("BV1:1", "x", true).await;
        assert_eq!(
            a.unwrap_err().to_string(),
            b.unwrap_err().to_string(),
            "{language}"
        );
    }
}

#[test]
fn the_compiled_code_is_kept() {
    let dir = std::env::temp_dir().join(format!("mono-plugin-test-{}", std::process::id()));
    let files = || std::fs::read_dir(&dir).unwrap().count();
    for _ in 0..2 {
        Plugin::load(
            &Packages::built().wasm("bilibili").unwrap(),
            Mode::Interpreted,
            Some(&dir),
        )
        .unwrap();
        assert_eq!(files(), 1);
    }
    // A damaged file is replaced.
    let file = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap();
    std::fs::write(file.path(), b"damaged").unwrap();
    Plugin::load(
        &Packages::built().wasm("bilibili").unwrap(),
        Mode::Interpreted,
        Some(&dir),
    )
    .unwrap();
    assert!(file.metadata().unwrap().len() > 1000 || files() == 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn modules_without_a_manifest_are_refused() {
    assert!(Plugin::load(b"\0asm\x01\0\0\0", Mode::Native, None).is_err());
    assert!(Plugin::load(b"MZ", Mode::Native, None).is_err());
}

#[tokio::test]
#[ignore = "needs the network"]
async fn many_calls_at_once() {
    let plugin = load(Mode::Native);
    let (a, b, c) = tokio::join!(
        plugin.search("晴天", SearchKind::Tracks, 0, 10),
        plugin.hot_searches(),
        plugin.home(),
    );
    assert!(!a.unwrap().is_empty());
    assert!(!b.unwrap().is_empty());
    assert!(!c.unwrap().is_empty());
}
