//! Application update checks, downloads, and restart handoff.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;
use rust_i18n::t;

use super::{AppEvent, AppState};

impl AppState {
    pub fn set_update_channel(
        &mut self,
        channel: crate::updater::UpdateChannel,
        cx: &mut Context<Self>,
    ) {
        if self.settings.update_channel == channel {
            return;
        }
        self.settings.update_channel = channel;
        self.save_settings();
        if !self.update.status.is_busy() {
            self.update.status = crate::updater::UpdateStatus::Idle;
        }
        cx.notify();
    }

    pub fn set_auto_check_updates(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.settings.auto_check_updates == enabled {
            return;
        }
        self.settings.auto_check_updates = enabled;
        self.save_settings();
        cx.notify();
    }

    /// Enable / disable launch-at-Windows-sign-in. The registry is updated
    /// immediately so the change takes effect on the next sign-in.
    pub fn set_auto_start(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.settings.auto_start == enabled {
            return;
        }
        match crate::autostart::sync(enabled) {
            Ok(()) => {
                self.settings.auto_start = enabled;
                self.save_settings();
                cx.notify();
            }
            Err(err) => {
                log::warn!("autostart: failed to set enabled={enabled}: {err}");
                cx.emit(AppEvent::Error(
                    t!("updater.autostart_failed", error = err).into_owned(),
                ));
            }
        }
    }

    /// Enable / disable automatic download + staged install of updates found
    /// by the silent background checker.
    pub fn set_auto_update(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.settings.auto_update == enabled {
            return;
        }
        self.settings.auto_update = enabled;
        self.save_settings();
        cx.notify();
    }

    pub fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        use crate::updater::{CheckOutcome, UpdateStatus};

        if self.update.status.is_busy() {
            return;
        }
        // Background checks must be silent: no toasts and no "Checking" badge.
        let silent = !manual;
        let installed = self.update.installed;
        let pref = self.settings.update_channel;
        let auto_update = self.settings.auto_update;
        let installed_channel = self.update.installed_channel.clone();
        if !silent {
            self.update.status = UpdateStatus::Checking;
            cx.notify();
        }

        let task = cx.background_executor().spawn(async move {
            crate::updater::check_blocking(installed, pref, installed_channel.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.update.last_checked_at = Some(Instant::now());
                match result {
                    Ok(CheckOutcome::UpToDate) => {
                        this.update.status = UpdateStatus::UpToDate;
                        if manual {
                            cx.emit(AppEvent::Notify(
                                t!("updater.up_to_date_toast").into_owned(),
                            ));
                        }
                    }
                    Ok(CheckOutcome::Available {
                        version,
                        notes,
                        info,
                    }) => {
                        if manual {
                            cx.emit(AppEvent::Notify(
                                t!("updater.available_toast", version = version.clone())
                                    .into_owned(),
                            ));
                        }
                        this.update.status = UpdateStatus::Available {
                            version,
                            notes,
                            info,
                        };
                        // Auto-update only makes sense for a Velopack install.
                        if auto_update && installed {
                            this.download_update_inner(true, cx);
                        }
                    }
                    Ok(CheckOutcome::ManualAvailable {
                        version,
                        notes,
                        release_url,
                    }) => {
                        let ver_toast = version.clone();
                        this.update.status = UpdateStatus::ManualAvailable {
                            version,
                            notes,
                            release_url,
                        };
                        if manual {
                            cx.emit(AppEvent::Notify(
                                t!("updater.available_toast", version = ver_toast).into_owned(),
                            ));
                        }
                    }
                    Err(err) => {
                        log::warn!("updater: check failed: {err}");
                        this.update.status = UpdateStatus::Error(err.clone());
                        if manual {
                            cx.emit(AppEvent::Error(
                                t!("updater.check_failed", error = err).into_owned(),
                            ));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Manual download from Settings (shows progress and toasts).
    pub fn download_update(&mut self, cx: &mut Context<Self>) {
        self.download_update_inner(false, cx);
    }

    /// `silent` is set by the automatic background updater: no toasts, and the
    /// downloaded package is staged so Velopack installs it on the app's next
    /// clean exit (and again on startup via `set_auto_apply_on_startup`).
    fn download_update_inner(&mut self, silent: bool, cx: &mut Context<Self>) {
        use crate::updater::UpdateStatus;
        use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

        let (version, notes, info) = match &self.update.status {
            UpdateStatus::Available {
                version,
                notes,
                info,
            } => (version.clone(), notes.clone(), info.clone()),
            _ => return,
        };

        let pref = self.settings.update_channel;
        let installed_channel = self.update.installed_channel.clone();
        self.update.status = UpdateStatus::Downloading {
            version: version.clone(),
            progress: 0,
            notes: notes.clone(),
        };
        cx.notify();

        let pct_atomic = Arc::new(AtomicU8::new(0));
        let done_flag = Arc::new(AtomicBool::new(false));
        let pct_writer = pct_atomic.clone();
        let done_writer = done_flag.clone();

        let download_task = cx.background_executor().spawn(async move {
            let res = crate::updater::download_blocking(
                pref,
                installed_channel.as_deref(),
                &info,
                move |p| {
                    pct_writer.store(p, Ordering::Relaxed);
                },
            );
            done_writer.store(true, Ordering::Release);
            res
        });

        let pct_reader = pct_atomic;
        let done_reader = done_flag;
        cx.spawn(async move |this, cx| {
            let mut last_seen = 0u8;
            while !done_reader.load(Ordering::Acquire) {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let cur = pct_reader.load(Ordering::Relaxed);
                if cur != last_seen {
                    last_seen = cur;
                    let _ = this.update(cx, |this, cx| {
                        if let UpdateStatus::Downloading { progress, .. } = &mut this.update.status
                        {
                            *progress = cur;
                            cx.notify();
                        }
                    });
                }
            }

            let result = download_task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(asset) => {
                        let ver_toast = version.clone();
                        this.update.status = UpdateStatus::ReadyToRestart {
                            version,
                            notes,
                            asset: asset.clone(),
                        };
                        if silent {
                            match crate::updater::stage_apply_and_restart(&asset, true) {
                                Ok(()) => {
                                    this.update.auto_staged = true;
                                    log::info!(
                                        "updater: auto-staged v{ver_toast}; install will apply on next restart"
                                    );
                                }
                                Err(err) => {
                                    // Non-fatal: the package is downloaded, so the user can
                                    // still apply it from the "Restart to Update" button.
                                    log::warn!("updater: failed to auto-stage v{ver_toast}: {err}");
                                }
                            }
                        } else {
                            cx.emit(AppEvent::Notify(
                                t!("updater.ready_toast", version = ver_toast).into_owned(),
                            ));
                        }
                    }
                    Err(err) => {
                        log::warn!("updater: download failed: {err}");
                        this.update.status = UpdateStatus::Error(err.clone());
                        if !silent {
                            cx.emit(AppEvent::Error(
                                t!("updater.download_failed", error = err).into_owned(),
                            ));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn apply_update_and_restart(&mut self, cx: &mut Context<Self>) {
        use crate::updater::UpdateStatus;

        let (version, asset) = match &self.update.status {
            UpdateStatus::ReadyToRestart { version, asset, .. } => (version.clone(), asset.clone()),
            _ => return,
        };

        self.update.status = UpdateStatus::Applying {
            version: version.clone(),
        };
        cx.notify();

        // Auto-update already staged the package; the updater helper is waiting
        // for this process to exit, so just quit and let it install + relaunch.
        if self.update.auto_staged {
            log::info!("updater: update already auto-staged, quitting to apply");
            cx.emit(AppEvent::QuitForUpdate);
            return;
        }

        match crate::updater::stage_apply_and_restart(&asset, false) {
            Ok(()) => {
                cx.emit(AppEvent::QuitForUpdate);
            }
            Err(err) => {
                log::error!("updater: failed to stage restart apply: {err}");
                self.update.status = UpdateStatus::Error(err.clone());
                cx.emit(AppEvent::Error(
                    t!("updater.apply_failed", error = err).into_owned(),
                ));
                cx.notify();
            }
        }
    }
}
