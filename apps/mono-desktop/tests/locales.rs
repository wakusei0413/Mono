//! Locale data integrity: every crate's translations cover the same keys in
//! English and Simplified Chinese, values are non-empty, and interpolation
//! placeholders match across languages.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn flatten(prefix: &str, value: &toml::Value, out: &mut BTreeMap<String, String>) {
    match value {
        toml::Value::Table(table) => {
            for (key, child) in table {
                if key == "_version" {
                    continue;
                }
                let key = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(&key, child, out);
            }
        }
        toml::Value::String(text) => {
            out.insert(prefix.to_string(), text.clone());
        }
        other => panic!("locale value {prefix} must be a string, got {other:?}"),
    }
}

fn load_dir(dir: &Path) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut locales = BTreeMap::<String, BTreeMap<String, String>>::new();
    for entry in std::fs::read_dir(dir).expect("locales directory") {
        let path = entry.expect("locale entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let file_name = path.file_name().unwrap().to_string_lossy();
        let locale = file_name
            .trim_end_matches(".toml")
            .rsplit('.')
            .next()
            .unwrap()
            .to_string();
        let raw = std::fs::read_to_string(&path).expect("read locale file");
        let value: toml::Value = toml::from_str(&raw).expect("parse locale TOML");
        let mut flat = BTreeMap::new();
        flatten("", &value, &mut flat);
        locales.entry(locale).or_default().extend(flat);
    }
    locales
}

fn placeholders(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some(start) = rest.find("%{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            panic!("unclosed placeholder in {text}");
        };
        out.insert(after[..end].to_string());
        rest = &after[end + 1..];
    }
    out
}

fn check_crate(name: &str, dir: PathBuf) {
    let locales = load_dir(&dir);
    let zh = locales
        .get("zh-CN")
        .unwrap_or_else(|| panic!("{name}: missing zh-CN locale files in {}", dir.display()));
    let en = locales
        .get("en")
        .unwrap_or_else(|| panic!("{name}: missing en locale files in {}", dir.display()));

    let zh_keys: BTreeSet<&String> = zh.keys().collect();
    let en_keys: BTreeSet<&String> = en.keys().collect();
    assert_eq!(
        zh_keys,
        en_keys,
        "{name}: zh-CN and en keys differ (zh-only: {:?}, en-only: {:?})",
        zh_keys.difference(&en_keys).collect::<Vec<_>>(),
        en_keys.difference(&zh_keys).collect::<Vec<_>>()
    );

    for key in zh_keys {
        let zh_text = &zh[key];
        let en_text = &en[key];
        assert!(
            !zh_text.trim().is_empty(),
            "{name}: empty zh-CN value for {key}"
        );
        assert!(
            !en_text.trim().is_empty(),
            "{name}: empty en value for {key}"
        );
        assert_eq!(
            placeholders(zh_text),
            placeholders(en_text),
            "{name}: placeholder mismatch for {key}: {zh_text:?} vs {en_text:?}"
        );
    }
}

#[test]
fn locales_are_complete_and_consistent() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    check_crate("mono-desktop", root.join("apps/mono-desktop/locales"));
    for crate_name in [
        "mono-core",
        "mono-audio",
        "mono-provider-netease",
        "mono-provider-qqmusic",
        "mono-provider-ytmusic",
        "mono-provider-spotify",
        "mono-provider-applemusic",
        "mono-provider-local",
        "mono-provider-bilibili",
    ] {
        check_crate(
            crate_name,
            root.join("crates").join(crate_name).join("locales"),
        );
    }
}
