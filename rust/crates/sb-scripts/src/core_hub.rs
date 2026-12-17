//! `sb-core` integration: [`ScriptHost`] implements `sb_core::traits::ScriptHost`
//! so `Hub::install_scripts` can hold it, and [`CoreHub`] implements
//! [`ScriptHub`] over an `sb_core::Hub` for everything the hub publishes today.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use sb_core::traits::AgentRef;
use sb_core::{Hub, Pending, PrDraft, Settings};
use serde_json::{Map as JsonMap, Value as Json};

use crate::convert::event_value;
use crate::host::ScriptHost;
use crate::interfaces::ScriptHub;

impl sb_core::traits::ScriptHost for ScriptHost {
    fn event(&self, name: &str, a: Option<&AgentRef>, extra: Option<JsonMap<String, Json>>) {
        let extra = extra.unwrap_or_default().iter().map(|(k, v)| (k.clone(), event_value(v))).collect();
        ScriptHost::event(self, name, a, extra);
    }
    fn touch(&self, a: &AgentRef) {
        ScriptHost::touch(self, a);
    }
    fn turn_ended(&self, a: &AgentRef) {
        ScriptHost::turn_ended(self, a);
    }
    fn rewrite(&self, a: &AgentRef, text: &str, from: &str) -> String {
        ScriptHost::rewrite(self, Some(a), text, from)
    }
    fn report_line(&self, a: &AgentRef, line: &str) -> (String, bool) {
        ScriptHost::report_line(self, Some(a), line)
    }
    fn has(&self, kind: &str, name: &str) -> bool {
        ScriptHost::has(self, kind, name)
    }
    fn screen_ask(&self, a: &AgentRef, p: &Arc<Pending>) -> String {
        ScriptHost::screen_ask(self, a, p)
    }
    fn notify_filter(&self, event: &str, a: Option<&AgentRef>, title: &str, body: &str) -> (String, String, bool) {
        ScriptHost::notify_filter(self, event, a, title, body)
    }
    fn pr_draft(&self, a: &AgentRef, d: PrDraft) -> PrDraft {
        ScriptHost::pr_draft(self, Some(a), d)
    }
    fn finish_check(&self, a: &AgentRef, step: &str, files: &[String]) -> anyhow::Result<()> {
        ScriptHost::finish_check(self, Some(a), step, files).map_err(anyhow::Error::msg)
    }
    fn pick_sprite(&self, a: &AgentRef, name: &str, pool: &[String]) -> String {
        ScriptHost::pick_sprite(self, Some(a), name, pool)
    }
    fn prompt_note(&self) -> String {
        ScriptHost::prompt_note(self)
    }
    fn turn_on(&self) {
        ScriptHost::turn_on(self);
    }
    fn poll(&self) {
        ScriptHost::poll(self);
    }
    fn set_problem(&self, text: &str) {
        ScriptHost::set_problem(self, text);
    }
    fn banner(&self) -> String {
        ScriptHost::banner(self)
    }
    fn ignore_repo(&self, key: &str, hash: &str) {
        ScriptHost::ignore_repo(self, key, hash);
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// [`ScriptHub`] over `sb_core::Hub`: sessions, settings, the dispatcher and the
/// crash guard come from the hub; everything `sb-core` does not publish yet
/// keeps the trait's defaults. The binary may wrap it to add views, hosts and
/// the MCP server.
pub struct CoreHub {
    hub: Weak<Hub>,
}

impl CoreHub {
    pub fn new(hub: &Arc<Hub>) -> CoreHub {
        CoreHub { hub: Arc::downgrade(hub) }
    }

    fn hub(&self) -> Option<Arc<Hub>> {
        self.hub.upgrade()
    }
}

impl ScriptHub for CoreHub {
    fn agents(&self) -> Vec<AgentRef> {
        self.hub().map(|h| h.agents()).unwrap_or_default()
    }
    fn archived(&self) -> Vec<AgentRef> {
        self.hub().map(|h| h.archived()).unwrap_or_default()
    }
    fn settings(&self) -> Settings {
        self.hub().map(|h| h.settings()).unwrap_or_default()
    }
    fn dispatcher(&self) -> Option<AgentRef> {
        self.hub().map(|h| h.dispatcher.clone())
    }
    fn limits(&self) -> BTreeMap<String, sb_core::Limits> {
        self.hub().map(|h| h.mu.lock().limits.clone().into_iter().collect()).unwrap_or_default()
    }
    fn script_boot(&self) -> (bool, i64) {
        self.hub()
            .map(|h| {
                let i = h.mu.lock();
                (i.scripts_off, i.script_starts)
            })
            .unwrap_or_default()
    }
    fn set_script_boot(&self, off: bool, starts: i64) {
        if let Some(h) = self.hub() {
            {
                let mut i = h.mu.lock();
                i.scripts_off = off;
                i.script_starts = starts;
            }
            h.save();
        }
    }
    fn send_from(&self, a: &AgentRef, text: &str, origin: &str) {
        a.send_from(text, origin);
    }
}
