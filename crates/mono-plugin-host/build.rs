//! Builds the plugins that come preinstalled, so they are never out of date,
//! and puts them next to the app: `target/<profile>/plugins/<id>.monoplugin`,
//! listed in `preinstalled.json` there. Nothing of them is compiled into the app;
//! whoever packs it takes that folder along. They are compiled in a target
//! directory of their own (`target/plugins`).

use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

/// `mono-provider-<name>` becomes `<name>.monoplugin`. The ones that start switched
/// off aren't ready for everyone.
const PLUGINS: [(&str, bool); 6] = [
    ("netease", true),
    ("qqmusic", false),
    ("ytmusic", false),
    ("applemusic", false),
    ("bilibili", true),
    ("lxmusic", true),
];
const TARGET: &str = "wasm32-unknown-unknown";

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf();
    // What ends up in the plugin; the core's desktop-only parts don't.
    for path in [
        "Cargo.lock",
        "crates/mono-plugin/src",
        "crates/mono-plugin/Cargo.toml",
        "crates/mono-core/Cargo.toml",
        "crates/mono-core/locales",
        "crates/mono-core/src/lib.rs",
        "crates/mono-core/src/cookies.rs",
        "crates/mono-core/src/lyrics.rs",
        "crates/mono-core/src/model.rs",
        "crates/mono-core/src/platform.rs",
        "crates/mono-core/src/provider.rs",
    ] {
        println!("cargo::rerun-if-changed={}", root.join(path).display());
    }
    for (name, _) in PLUGINS {
        for part in ["src", "locales", "plugin.json", "Cargo.toml"] {
            let path = root.join(format!("crates/mono-provider-{name}/{part}"));
            println!("cargo::rerun-if-changed={}", path.display());
        }
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    // OUT_DIR is `<target>[/triple]/<profile>/build/<crate>/out`; the plugin is
    // the same for every triple and profile, so they share one directory.
    let target = out
        .ancestors()
        .find(|p| p.join(".rustc_info.json").exists() || p.join("CACHEDIR.TAG").exists())
        .unwrap_or(&out)
        .join("plugins");

    // `<profile>/build/<crate>/out`
    let packages = out.ancestors().nth(3).expect("profile").join("plugins");
    // Build caches keep what cargo knows about, not this folder.
    println!(
        "cargo::rerun-if-changed={}",
        packages.join("preinstalled.json").display()
    );
    // Whoever packs the app takes all of it, so nothing old may stay.
    let _ = std::fs::remove_dir_all(&packages);
    std::fs::create_dir_all(&packages).expect("the plugin folder");

    let mut index = Vec::new();
    for (name, enabled) in PLUGINS {
        build(name, &root, &target);
        let built = target
            .join(TARGET)
            .join("plugin")
            .join(format!("mono_provider_{name}.wasm"));
        let wasm = std::fs::read(&built).expect("the built plugin");
        let manifest = root.join(format!("crates/mono-provider-{name}/plugin.json"));
        let manifest = std::fs::read(manifest).expect("plugin.json");
        let manifest: Value = serde_json::from_slice(&manifest).expect("a valid plugin.json");
        assert_eq!(manifest["id"], name);
        std::fs::write(packages.join(format!("{name}.monoplugin")), &wasm).expect("the plugin");
        let digest = Sha256::digest(&wasm);
        let sha256: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        index.push(json!({ "sha256": sha256, "enabled": enabled, "manifest": manifest }));
    }
    let index = serde_json::to_vec_pretty(&index).expect("json");
    let list = packages.join("preinstalled.json");
    std::fs::write(&list, index).expect("the plugin list");
    // Cargo would take a file from now for a change and build again every time.
    std::fs::File::options()
        .write(true)
        .open(&list)
        .and_then(|f| f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)))
        .expect("the time of the plugin list");
    // For tests and examples, which run from other folders.
    println!(
        "cargo::rustc-env=MONO_PLUGIN_PACKAGES={}",
        packages.display()
    );
}

fn build(name: &str, root: &Path, target: &Path) {
    let mut cargo = Command::new(env::var_os("CARGO").expect("CARGO"));
    // The outer build's settings are for another target.
    for (name, _) in env::vars_os() {
        let name = name.to_string_lossy();
        if (name.starts_with("CARGO") && name != "CARGO_HOME")
            || name.starts_with("RUSTC")
            || name.starts_with("RUSTFLAGS")
            || name.starts_with("RUSTDOC")
        {
            cargo.env_remove(&*name);
        }
    }
    let status = cargo
        .current_dir(root)
        .args(["rustc", "-p", &format!("mono-provider-{name}"), "--lib"])
        .args(["--crate-type", "cdylib", "--profile", "plugin"])
        .args(["--target", TARGET, "--target-dir"])
        .arg(target)
        .status()
        .expect("cargo runs");
    assert!(
        status.success(),
        "building the {name} plugin failed (is the target installed? `rustup target add {TARGET}`)"
    );
}
