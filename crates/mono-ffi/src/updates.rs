//! Updates of the phone app itself: looking for them, downloading, and telling
//! the app when one is ready. Putting it in place is up to the app.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mono_runtime::preferences::UpdateChannel;
use mono_runtime::state::Events;
use mono_runtime::updates::{self, Installed, Update};

use crate::{Message, MonoCore, Session};

/// The same as on the desktop.
const FIRST_CHECK: Duration = Duration::from_secs(8);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UpdateKind {
    /// Only the interface: in place as soon as it starts again.
    Interface,
    /// The whole app, by the system's installer.
    App,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading {
        percent: u32,
    },
    /// Downloaded and verified.
    Ready {
        path: String,
    },
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UpdateState {
    /// Every night's version instead of the stable ones.
    pub nightly: bool,
    pub auto_check: bool,
    pub auto_download: bool,
    pub status: UpdateStatus,
    /// Of the update that was found.
    pub version: Option<String>,
    pub kind: Option<UpdateKind>,
    pub notes: String,
    pub size: u64,
}

pub(crate) struct Updater {
    installed: Installed,
    dir: PathBuf,
    test: Option<String>,
    status: UpdateStatus,
    found: Option<Update>,
    /// Answers to an older question are dropped.
    asked: u64,
    sent: Option<UpdateState>,
}

#[uniffi::export]
impl MonoCore {
    /// Turn updates on for an app that was released: `runtime` names its native
    /// half, downloads go to `dir`. `test` is a server with a release to try.
    pub fn start_updates(&self, runtime: String, dir: String, test: Option<String>) {
        self.run(move |s, _| {
            if s.updater.is_some() {
                return;
            }
            s.updater = Some(Updater {
                installed: Installed {
                    runtime,
                    ..Default::default()
                },
                dir: dir.into(),
                test,
                status: UpdateStatus::Idle,
                found: None,
                asked: 0,
                sent: None,
            });
            let tx = s.tx.clone();
            mono_runtime::runtime::handle().spawn(async move {
                tokio::time::sleep(FIRST_CHECK).await;
                loop {
                    let check = Message::Run(Box::new(|s: &mut Session, _: &mut Events| {
                        if s.app.settings.auto_check_updates {
                            s.check_update();
                        }
                    }));
                    if tx.send(check).is_err() {
                        break;
                    }
                    tokio::time::sleep(CHECK_EVERY).await;
                }
            });
        });
    }

    /// The interface that runs now, if it isn't the one in the app, and those
    /// that failed to start. Call whenever an interface starts.
    pub fn interface_started(&self, version: Option<String>, failed: Vec<String>) {
        self.run(move |s, _| {
            let Some(updater) = &mut s.updater else {
                return;
            };
            updater.sent = None;
            if updater.installed.interface != version || updater.installed.failed != failed {
                updater.installed.interface = version;
                updater.installed.failed = failed;
                updater.asked += 1;
                updater.found = None;
                updater.status = UpdateStatus::Idle;
            }
        });
    }

    pub fn check_update(&self) {
        self.run(|s, _| s.check_update());
    }

    pub fn download_update(&self) {
        self.run(|s, _| s.download_update());
    }

    /// What was downloaded could not be put in place.
    pub fn update_failed(&self) {
        self.run(|s, _| {
            if let Some(updater) = &mut s.updater {
                updater.status = UpdateStatus::Failed;
            }
        });
    }

    pub fn set_nightly_updates(&self, on: bool) {
        self.run(move |s, _| {
            let channel = if on {
                UpdateChannel::Nightly
            } else {
                UpdateChannel::Stable
            };
            if s.app.settings.update_channel == channel {
                return;
            }
            s.app.settings.update_channel = channel;
            s.app.save_settings();
            if let Some(updater) = &mut s.updater {
                updater.asked += 1;
                updater.found = None;
                updater.status = UpdateStatus::Idle;
            }
        });
    }

    pub fn set_auto_check_updates(&self, on: bool) {
        self.run(move |s, _| {
            s.app.settings.auto_check_updates = on;
            s.app.save_settings();
        });
    }

    pub fn set_auto_download_updates(&self, on: bool) {
        self.run(move |s, _| {
            s.app.settings.auto_update = on;
            s.app.save_settings();
        });
    }
}

impl Session {
    fn check_update(&mut self) {
        let channel = self.app.settings.update_channel;
        let Some(updater) = &mut self.updater else {
            return;
        };
        if matches!(
            updater.status,
            UpdateStatus::Checking | UpdateStatus::Downloading { .. } | UpdateStatus::Ready { .. }
        ) {
            return;
        }
        updater.status = UpdateStatus::Checking;
        updater.asked += 1;
        let asked = updater.asked;
        let (installed, test) = (updater.installed.clone(), updater.test.clone());
        let tx = self.tx.clone();
        mono_runtime::runtime::handle().spawn(async move {
            let found = updates::check(channel, &installed, test.as_deref()).await;
            let _ = tx.send(answer(asked, move |updater| match found {
                Ok(Some(update)) => {
                    updater.found = Some(update);
                    updater.status = UpdateStatus::Available;
                }
                Ok(None) => {
                    updates::clear(&updater.dir);
                    updater.found = None;
                    updater.status = UpdateStatus::UpToDate;
                }
                Err(e) => {
                    log::warn!("updater: check failed: {e}");
                    updater.found = None;
                    updater.status = UpdateStatus::Failed;
                }
            }));
        });
    }

    fn download_update(&mut self) {
        let Some(updater) = &mut self.updater else {
            return;
        };
        let (Some(update), UpdateStatus::Available) = (updater.found.clone(), &updater.status)
        else {
            return;
        };
        updater.status = UpdateStatus::Downloading { percent: 0 };
        let asked = updater.asked;
        let (dir, test) = (updater.dir.clone(), updater.test.clone());
        let tx = self.tx.clone();
        mono_runtime::runtime::handle().spawn(async move {
            let news = std::sync::Mutex::new(tx.clone());
            let progress: updates::Progress = Arc::new(move |percent| {
                let percent = percent.into();
                let _ = news.lock().unwrap().send(answer(asked, move |updater| {
                    updater.status = UpdateStatus::Downloading { percent };
                }));
            });
            let path = updates::fetch(&update, &dir, test.as_deref(), progress).await;
            let _ = tx.send(answer(asked, move |updater| {
                updater.status = match path {
                    Ok(path) => UpdateStatus::Ready {
                        path: path.to_string_lossy().into_owned(),
                    },
                    Err(e) => {
                        log::warn!("updater: download failed: {e}");
                        UpdateStatus::Failed
                    }
                };
            }));
        });
    }

    pub(crate) fn publish_update(&mut self) {
        let settings = &self.app.settings;
        let Some(updater) = &mut self.updater else {
            return;
        };
        let found = updater.found.as_ref();
        let now = UpdateState {
            nightly: settings.update_channel == UpdateChannel::Nightly,
            auto_check: settings.auto_check_updates,
            auto_download: settings.auto_update,
            status: updater.status.clone(),
            version: found.map(|u| u.release.version.clone()),
            kind: found.map(|u| match u.kind {
                updates::UpdateKind::Interface => UpdateKind::Interface,
                updates::UpdateKind::App => UpdateKind::App,
            }),
            notes: found.map(|u| u.release.notes.clone()).unwrap_or_default(),
            size: found.map_or(0, |u| u.package().size),
        };
        if updater.sent.as_ref() != Some(&now) {
            self.listener.on_update(now.clone());
            updater.sent = Some(now);
        }
    }
}

fn answer(asked: u64, apply: impl FnOnce(&mut Updater) + Send + 'static) -> Message {
    Message::Run(Box::new(move |s, _| {
        if let Some(updater) = s.updater.as_mut().filter(|u| u.asked == asked) {
            apply(updater);
        }
    }))
}
