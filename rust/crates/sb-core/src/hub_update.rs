//! Port of hub_update.go: background release checks, manual update checks,
//! staged downloads, and restart-to-update coordination.

use crate::hub::Hub;
use crate::traits::Updater;
use crate::types::State;
use parking_lot::RwLock;
use std::any::Any;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

static APP_VERSION: RwLock<&'static str> = RwLock::new("dev");

/// Current build version (Go `var version = "dev"`).
pub fn app_version() -> &'static str {
    *APP_VERSION.read()
}

/// Set the build version at start-up (or in tests).
pub fn set_app_version(v: &'static str) {
    *APP_VERSION.write() = v;
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UpdateError {
    /// Go `errNoSelfUpdate`.
    #[error("this build of Switchboard does not update itself")]
    NoSelfUpdate,
    /// Go `errDevBuild`.
    #[error("this is a development build of Switchboard, which does not update itself")]
    DevBuild,
    #[error("no newer release was found")]
    NoNewerRelease,
    #[error("this window cannot restart Switchboard")]
    CannotRestart,
}

impl Updater for sb_update::Updater {
    fn version(&self) -> String {
        self.version.clone()
    }
    fn ready_tag(&self) -> String {
        self.ready_tag()
    }
    fn latest_tag(&self) -> anyhow::Result<String> {
        self.latest_tag()
    }
    fn check_and_stage(&self, _progress: &dyn Fn(i64, i64)) -> anyhow::Result<String> {
        self.check_and_stage()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Hub {
    /// Go `watchUpdates`: poll hourly for a newer release when automatic updates are enabled.
    pub fn watch_updates(self: &Arc<Self>, u: Arc<dyn Updater>) {
        if sb_update::parse_tag(&u.version()).is_none() {
            return;
        }
        let h = Arc::downgrade(self);
        std::thread::spawn(move || {
            let ready = u.ready_tag();
            if !ready.is_empty() {
                if let Some(hub) = h.upgrade() {
                    hub.set_update_ready(&ready);
                } else {
                    return;
                }
            }
            let mut last = String::new();
            loop {
                let Some(hub) = h.upgrade() else { return };
                if !hub.settings().updates_off {
                    match hub.stage_update() {
                        Err(e) => {
                            let msg = e.to_string();
                            if msg != last {
                                eprintln!("update check: {e}");
                                last = msg;
                            }
                        }
                        Ok(tag) if !tag.is_empty() => {
                            last.clear();
                            hub.set_update_ready(&tag);
                        }
                        Ok(_) => {}
                    }
                }
                drop(hub);
                std::thread::sleep(Duration::from_secs(3600));
            }
        });
    }

    /// Go `stageUpdate`: serialize staging downloads via `stage_mu`.
    pub fn stage_update(&self) -> anyhow::Result<String> {
        let _g = self.stage_mu.lock();
        let u = self.mu.lock().updater.clone().ok_or(UpdateError::NoSelfUpdate)?;
        u.check_and_stage(&|_, _| {})
    }

    /// Go `CheckForUpdates`: returns `(tag, ready)`.
    /// When `updates_off` is true, only queries the latest tag (`ready == false`).
    /// When `updates_off` is false, downloads and stages it (`ready == true`).
    pub fn check_for_updates(&self) -> anyhow::Result<(String, bool)> {
        let u = self.mu.lock().updater.clone().ok_or(UpdateError::NoSelfUpdate)?;
        if self.settings().updates_off {
            let latest = u.latest_tag()?;
            if !sb_update::newer_tag(&u.version(), &latest) {
                return Ok((String::new(), false));
            }
            return Ok((latest, false));
        }
        let tag = self.stage_update()?;
        if tag.is_empty() {
            return Ok((String::new(), false));
        }
        self.set_update_ready(&tag);
        Ok((tag, true))
    }

    /// Go `DownloadUpdate`.
    pub fn download_update(&self) -> anyhow::Result<String> {
        if self.mu.lock().updater.is_none() {
            return Err(UpdateError::NoSelfUpdate.into());
        }
        let tag = self.stage_update()?;
        if tag.is_empty() {
            return Err(UpdateError::NoNewerRelease.into());
        }
        Ok(tag)
    }

    /// Go `FetchUpdate`: check and stage on demand (used by the MCP update tool).
    /// Returns `(current, tag)` where `tag` is empty when already up to date.
    pub fn fetch_update(&self) -> anyhow::Result<(String, String)> {
        let Some(u) = self.mu.lock().updater.clone() else {
            let v = app_version();
            if sb_update::parse_tag(v).is_none() {
                return Err(UpdateError::DevBuild.into());
            }
            return Err(UpdateError::NoSelfUpdate.into());
        };
        let current = u.version();
        if sb_update::parse_tag(&current).is_none() {
            return Err(UpdateError::DevBuild.into());
        }
        let tag = self.stage_update()?;
        if tag.is_empty() {
            return Ok((current, String::new()));
        }
        let changed = {
            let mut i = self.mu.lock();
            let c = i.update_tag != tag || !i.update_asked;
            i.update_tag = tag.clone();
            i.update_asked = true;
            c
        };
        if changed {
            self.each(|v| v.update_changed());
        }
        Ok((current, tag))
    }

    /// Go `updateProgress`.
    pub fn update_progress(&self, tag: &str, got: i64, total: i64) {
        self.each(|v| v.update_progress(tag, got, total));
    }

    /// Go `setUpdateReady`.
    pub fn set_update_ready(&self, tag: &str) {
        let changed = {
            let mut i = self.mu.lock();
            let c = i.update_tag != tag;
            i.update_tag = tag.to_string();
            c
        };
        if changed {
            self.each(|v| v.update_changed());
        }
    }

    /// Go `UpdateReady`.
    pub fn update_ready(&self) -> String {
        let i = self.mu.lock();
        if i.settings.updates_off && !i.update_asked {
            return String::new();
        }
        i.update_tag.clone()
    }

    /// Go `midTurn`: names the sessions whose turn a restart would stop.
    pub fn mid_turn(&self) -> Vec<String> {
        let mut names = Vec::new();
        let all = std::iter::once(self.dispatcher.clone()).chain(self.agents());
        for a in all {
            let s = a.snapshot();
            if s.state == State::Working || s.state == State::Starting {
                names.push(s.meta.title);
            }
        }
        names
    }

    /// Go `restartBusy`: a restart drops a pending question and stops helpers,
    /// so those count as busy too.
    pub fn restart_busy(&self) -> bool {
        let hh = self.hosts();
        let all = std::iter::once(self.dispatcher.clone()).chain(self.agents());
        for a in all {
            let s = a.snapshot();
            if hh.keeps_running(&s.meta) {
                continue;
            }
            if matches!(s.state, State::Working | State::Starting | State::Background | State::NeedsYou) {
                return true;
            }
        }
        false
    }

    /// Go `restartWhenIdle`.
    pub fn restart_when_idle(self: &Arc<Self>) {
        if self.idle_restart.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return;
        }
        self.each(|v| v.update_changed());
        let h = self.clone();
        std::thread::spawn(move || {
            while h.idle_restart.load(Ordering::SeqCst) {
                if !h.restart_busy()
                    && h.idle_restart.compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst).is_ok()
                {
                    if let Err(err) = h.restart_to_update() {
                        let msg = err.to_string();
                        h.each(|v| v.restart_failed(&msg));
                    }
                    return;
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }

    /// Go `cancelIdleRestart`.
    pub fn cancel_idle_restart(&self) {
        if self.idle_restart.compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            self.each(|v| v.update_changed());
        }
    }

    /// Go `RestartToUpdate`: install the staged release, stop every session, and
    /// start the new version. Returns only on failure (or if already restarting).
    pub fn restart_to_update(&self) -> anyhow::Result<()> {
        let restart = self.mu.lock().restart.clone().ok_or(UpdateError::CannotRestart)?;
        if self.restarting.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Ok(());
        }
        self.each(|v| v.update_changed());
        let err = restart();
        self.restarting.store(false, Ordering::SeqCst);
        self.each(|v| v.update_changed());
        err
    }

    /// Go `setLaunchUpdateFailure`.
    pub fn set_launch_update_failure(&self, msg: &str) {
        self.mu.lock().launch_update_failure = msg.to_string();
    }

    /// Go `takeLaunchUpdateFailure`.
    pub fn take_launch_update_failure(&self) -> String {
        std::mem::take(&mut self.mu.lock().launch_update_failure)
    }
}
