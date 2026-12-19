use super::Events;
use super::{AppEvent, AppState};
use anyhow::{Context as _, Result, ensure};
use rust_i18n::t;
use std::{path::PathBuf, process::Command};

mod upnp;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Extension {
    name: String,
    query: String,
}

fn parse_extension(data: &str) -> Result<Extension> {
    let mut ext: Extension = toml::from_str(data)?;
    ext.name = ext.name.trim().to_owned();
    ensure!(
        (1..=50).contains(&ext.name.chars().count()) && !ext.name.contains(char::is_control),
        "Invalid extension name"
    );
    mono_provider_local::LibraryQuery::parse(&ext.query)?;
    Ok(ext)
}

impl AppState {
    pub fn position_sidebar(&mut self, right: bool, cx: &mut Events) {
        self.settings.sidebar_right = right;
        self.save_settings();
        cx.notify();
    }

    pub fn remove_extension(&mut self, name: &str, cx: &mut Events) {
        self.settings.library_extensions.retain(|e| e.0 != name);
        self.save_settings();
        cx.notify();
    }

    pub fn install_extension(&self, path: PathBuf, cx: &mut Events) {
        self.io(
            cx,
            async move {
                tokio::task::spawn_blocking(move || {
                    use std::io::Read;
                    let mut data = String::new();
                    std::fs::File::open(path)?
                        .take(16385)
                        .read_to_string(&mut data)?;
                    ensure!(data.len() <= 16384, "Extension exceeds 16 KiB");
                    parse_extension(&data)
                })
                .await?
            },
            |s, res, cx| match res {
                Ok(ext) => {
                    s.settings.library_extensions.retain(|e| e.0 != ext.name);
                    s.settings
                        .library_extensions
                        .push((ext.name.clone(), ext.query));
                    s.save_settings();
                    cx.emit(AppEvent::Notify(
                        t!("tracks.install_done", name = ext.name).into_owned(),
                    ));
                    cx.notify();
                }
                Err(e) => cx.emit(AppEvent::Error(e.to_string())),
            },
        );
    }

    pub fn mount_library(&self, path: PathBuf, cx: &mut Events) {
        self.io(
            cx,
            async move {
                tokio::task::spawn_blocking(move || {
                    ensure!(path.is_absolute(), "Expected an absolute directory path");
                    std::fs::read_dir(&path)?;
                    Ok(path)
                })
                .await?
            },
            |s, res, cx| match res {
                Ok(path) => s.add_local_folders(vec![path], cx),
                Err(e) => cx.emit(AppEvent::Error(e.to_string())),
            },
        );
    }

    pub fn import_audio(&mut self, root: PathBuf, address: Option<String>, cx: &mut Events) {
        if self.importing_audio {
            return;
        }
        self.importing_audio = true;
        cx.emit(AppEvent::Notify(t!("tracks.importing_audio").into_owned()));
        cx.notify();
        self.io(
            cx,
            async move {
                let kind = if address.is_some() { "UPnP" } else { "CD" };
                let dir = root.join(format!("Mono-{kind}-{}", mono_core::now_ms()));
                let dir_create = dir.clone();
                tokio::task::spawn_blocking(move || std::fs::create_dir(&dir_create)).await??;
                let result: Result<usize> = async {
                    let count = if let Some(url) = address {
                        upnp::import(&url, &dir).await?
                    } else {
                        let dest = dir.clone();
                        tokio::task::spawn_blocking(move || rip(dest)).await??
                    };
                    ensure!(count > 0, "No supported audio tracks found");
                    Ok(count)
                }
                .await;
                let count = match result {
                    Ok(c) => c,
                    Err(e) => {
                        let empty_dir = dir.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = std::fs::remove_dir(&empty_dir);
                        })
                        .await;
                        return Err(e);
                    }
                };
                Ok((dir, count))
            },
            |s, res, cx| {
                s.importing_audio = false;
                match res {
                    Ok((dir, count)) => {
                        s.add_local_folders(vec![dir], cx);
                        cx.emit(AppEvent::Notify(
                            t!("tracks.audio_imported", count = count).into_owned(),
                        ));
                    }
                    Err(e) => cx.emit(AppEvent::Error(format!("{e:#}"))),
                }
                cx.notify();
            },
        );
    }
}

fn rip(dir: PathBuf) -> Result<usize> {
    let mut cmd = Command::new("cdparanoia");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let status = cmd
        .args(["-B", "-w"])
        .current_dir(&dir)
        .stdin(std::process::Stdio::null())
        .status()
        .context("cdparanoia -B -w (PATH)")?;
    ensure!(status.success(), "cdparanoia: {status}");
    let mut count = 0;
    for file in std::fs::read_dir(dir)? {
        let file = file?;
        if file
            .path()
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
            && file.metadata()?.len() > 44
        {
            count += 1;
        }
    }
    Ok(count)
}

#[test]
fn extensions_are_declarative() {
    assert!(parse_extension(include_str!("../../../../docs/hi-res.toml")).is_ok());
    assert!(parse_extension("name='bad'\nquery='???'").is_err());
    assert!(parse_extension("name='bad'\nquery='%year% IS 2020'\ncommand='run'").is_err());
}
