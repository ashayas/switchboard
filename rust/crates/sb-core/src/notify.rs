//! Port of notify.go: OS notifications filtered by settings and scripts.

use crate::agent::Agent;
use crate::hub::Hub;
use std::sync::Arc;

/// Go `platform.HasNotifications`: true on macOS.
pub const HAS_NOTIFICATIONS: bool = cfg!(target_os = "macos");

/// One entry in `NOTIFY_EVENTS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotifyEvent {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
}

/// Go `notifyEvents`.
pub const NOTIFY_EVENTS: &[NotifyEvent] = &[
    NotifyEvent { key: "need", label: "A session needs you", help: "It asks a question or wants permission." },
    NotifyEvent { key: "done", label: "A session finishes its turn", help: "" },
    NotifyEvent { key: "fail", label: "A session fails", help: "" },
    NotifyEvent { key: "goal", label: "A goal finishes", help: "" },
];

impl Hub {
    /// Go `Hub.notifyOS`.
    pub fn notify_os(&self, event: &str, a: &Arc<Agent>, what: &str) {
        if !HAS_NOTIFICATIONS || self.settings().notify_off.iter().any(|x| x == event) {
            return;
        }
        let title = if Arc::ptr_eq(a, &self.dispatcher) {
            "Dispatcher".to_string()
        } else {
            a.snapshot().meta.title
        };
        let (title, body, ok) = self.scripts().notify_filter(event, Some(a), &title, what);
        if !ok {
            return;
        }
        self.post_os(&title, &body);
    }

    /// Go `Hub.postOS`: ask a native window to post an OS notification if unfocused.
    pub fn post_os(&self, title: &str, body: &str) {
        let native = {
            let i = self.mu.lock();
            i.views.iter().rev().find(|v| v.is_native()).cloned()
        };
        if let Some(v) = native {
            v.notify_if_unfocused(title, body);
        }
    }
}
