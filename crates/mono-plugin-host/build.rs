//! Builds the bundled plugins from their crates, so they are never out of
//! date. They get their own target directory (`target/plugins`).

use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

/// `mono-provider-<name>` becomes `<name>.wasm`.
const PLUGINS: [&str; 5] = ["applemusic", "bilibili", "netease", "qqmusic", "ytmusic"];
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
    for name in PLUGINS {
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

    for name in PLUGINS {
        build(name, &root, &target);
        let built = target
            .join(TARGET)
            .join("plugin")
            .join(format!("mono_provider_{name}.wasm"));
        std::fs::copy(&built, out.join(format!("{name}.wasm"))).expect("the built plugin");
    }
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
