//! Port of ui_boot.go: the saved scripted interface, and falling back to the
//! default one after Switchboard ended quickly twice in a row with it on.
//! `Hub::use_ui` (choosing an interface, which ends a skipped run) lives with
//! settings.go; see its port.

use crate::Hub;
use serde_json::Value;
use std::time::Duration;

pub const UI_START_GRACE: Duration = Duration::from_secs(10);
pub const UI_STARTS_TO_DROP: i64 = 2;

impl Hub {
    /// The interface to show: its name and definition, or ("", None) for Default
    /// (also during a run started with the saved interface skipped).
    pub fn active_ui(&self) -> (String, Option<Value>) {
        let i = self.mu.lock();
        if i.ui_skip {
            return (String::new(), None);
        }
        saved_ui(&i.settings)
    }

    /// Counts a start with the saved interface on; after `UI_STARTS_TO_DROP`
    /// starts that each ended within `UI_START_GRACE`, switches back to Default
    /// and tells the dispatcher. `skip` runs this time without it.
    pub fn boot_ui(&self, skip: bool) {
        {
            let mut i = self.mu.lock();
            i.ui_skip = skip;
            let (name, _) = saved_ui(&i.settings);
            if name.is_empty() || skip {
                i.ui_starts = 0;
            } else if i.ui_starts >= UI_STARTS_TO_DROP {
                i.settings.interface.clear();
                i.ui_starts = 0;
                let q = crate::style::go_quote(&name);
                i.reports.push(format!(
                    "Switchboard ended within {} seconds of starting {} times in a row with the interface {q} on, so it switched back to Default. {q} is still saved.",
                    UI_START_GRACE.as_secs(),
                    UI_STARTS_TO_DROP
                ));
            } else {
                i.ui_starts += 1;
            }
        }
        self.save();
    }

    /// The interface ran past the grace period: reset the count.
    pub fn ui_started(&self) {
        let was = std::mem::take(&mut self.mu.lock().ui_starts);
        if was != 0 {
            self.save();
        }
    }
}

/// Go `savedUILocked`: the chosen interface if it is saved.
pub fn saved_ui(s: &crate::Settings) -> (String, Option<Value>) {
    let name = &s.interface;
    match s.interfaces.get(name) {
        Some(raw) if !name.is_empty() => (name.clone(), Some(raw.clone())),
        _ => (String::new(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    const TEST_UI: &str = r#"{"name":"Compact","slots":{"header":{"type":"label","text":"hi"}}}"#;

    fn ui_hub() -> (tempfile::TempDir, String, Arc<Hub>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json").to_string_lossy().to_string();
        let h = Hub::new(BTreeMap::new(), &path);
        h.update_settings(|s| {
            s.interfaces = BTreeMap::from([("Compact".to_string(), serde_json::from_str(TEST_UI).unwrap())]);
            s.interface = "Compact".into();
        });
        (dir, path, h)
    }

    fn boot_again(path: &str, skip: bool) -> Arc<Hub> {
        let h = Hub::new(BTreeMap::new(), path);
        h.boot_ui(skip);
        h
    }

    #[test]
    fn interfaces_save_and_load() {
        let (_d, path, _) = ui_hub();
        let h = Hub::new(BTreeMap::new(), &path);
        let s = h.settings();
        assert!(s.interface == "Compact" && s.interfaces.len() == 1, "loaded interface {:?}, {} saved", s.interface, s.interfaces.len());
        let (name, raw) = h.active_ui();
        let want: Value = serde_json::from_str(TEST_UI).unwrap();
        assert!(name == "Compact" && raw == Some(want), "active {name:?} {raw:?}");
    }

    #[test]
    fn default_is_empty_interface() {
        let (_d, path, h) = ui_hub();
        h.update_settings(|s| s.interface.clear());
        let h = Hub::new(BTreeMap::new(), &path);
        let (name, raw) = h.active_ui();
        assert!(name.is_empty() && raw.is_none(), "Default should be on, got {name:?}");
        assert!(h.settings().interfaces.contains_key("Compact"), "switching to Default dropped the saved interface");
    }

    #[test]
    fn skip_ignores_saved_interface_for_the_run() {
        let (_d, path, h) = ui_hub();
        h.boot_ui(false);
        let h = Hub::new(BTreeMap::new(), &path);
        h.boot_ui(true);
        assert_eq!(h.active_ui().0, "", "skipped run shows an interface");
        let h = Hub::new(BTreeMap::new(), &path);
        assert_eq!(h.settings().interface, "Compact", "skip changed the saved choice");
        assert_eq!(h.mu.lock().ui_starts, 0, "skipped run left the crash count");
        h.boot_ui(true);
        h.use_ui(|s| {
            s.interfaces.insert("Other".into(), serde_json::from_str(TEST_UI).unwrap());
            s.interface = "Other".into();
        });
        assert_eq!(h.active_ui().0, "Other", "choosing an interface during a skipped run");
    }

    #[test]
    fn two_short_startups_switch_to_default() {
        let (_d, path, _) = ui_hub();
        boot_again(&path, false);
        let h = boot_again(&path, false);
        assert!(h.active_ui().0 == "Compact" && h.mu.lock().reports.is_empty(), "second startup");
        let h = boot_again(&path, false);
        assert_eq!(h.active_ui().0, "", "after two short startups the interface is still on");
        let reports = h.mu.lock().reports.clone();
        assert!(reports.len() == 1 && reports[0].contains("\"Compact\"") && reports[0].contains("Default"), "dispatcher report {reports:?}");
        let h = Hub::new(BTreeMap::new(), &path);
        let s = h.settings();
        assert!(s.interface.is_empty() && h.mu.lock().ui_starts == 0, "saved interface {:?}", s.interface);
        assert!(s.interfaces.contains_key("Compact"), "switching back to Default deleted the interface");
    }

    #[test]
    fn long_run_resets_crash_count() {
        let (_d, path, _) = ui_hub();
        boot_again(&path, false).ui_started();
        boot_again(&path, false);
        let h = boot_again(&path, false);
        assert_eq!(h.active_ui().0, "Compact", "a run past the grace period should reset the count");
        let h = boot_again(&path, false);
        assert_eq!(h.active_ui().0, "", "two short startups after the reset left it on");
    }

    #[test]
    fn run_without_interface_breaks_the_row() {
        let (_d, path, _) = ui_hub();
        boot_again(&path, false);
        boot_again(&path, true);
        boot_again(&path, false);
        let h = boot_again(&path, false);
        assert_eq!(h.active_ui().0, "Compact", "a skipped run between short startups should reset the count");
    }

    #[test]
    fn repicking_the_same_interface_ends_the_skip() {
        let (_d, _path, h) = ui_hub();
        h.boot_ui(true);
        h.update_settings(|s| s.theme = "Gruvbox".into());
        assert_eq!(h.active_ui().0, "", "a settings change unrelated to the interface ended the skip");
        h.use_ui(|s| s.interface = "Compact".into());
        assert_eq!(h.active_ui().0, "Compact", "re-picking the saved interface during a skipped run");
    }
}
