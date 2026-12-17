//! An in-memory `Session` for driver tests, with agent.go's semantics for
//! the operations drivers use (simplified where the hub is involved).

use crate::session::Session;
use crate::shim::{Entry, EntryKind, Image, Pending, State, Sub};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Default)]
pub struct Mock {
    pub state: State,
    pub activity: String,
    pub replaying: bool,
    pub live_replay: bool,
    pub dispatcher: bool,
    pub effort_seen: String,
    pub cost: f64,
    pub last_at: i128,
    pub at: Vec<i128>,
    pub entries: Vec<Entry>,
    pub tool_idx: HashMap<String, usize>,
    pub subs: HashMap<String, Sub>,
    pub sub_order: Vec<String>,
    pub pending: Vec<Pending>,
    pub written: Vec<Value>,
    pub turn_ends: Vec<String>,
    pub unread: usize,
    pub adopted: String,
    pub shell: Vec<(String, String)>,
    pub events: Vec<String>,
    pub diffs: Vec<String>,
    pub cloud: crate::shim::CloudRef,
    pub track: crate::cloud::CloudTrack,
    pub err: String,
}

impl Mock {
    pub fn texts(&self, kind: EntryKind) -> Vec<String> {
        self.entries.iter().filter(|e| e.kind == kind).map(|e| e.text.clone()).collect()
    }
}

impl Session for Mock {
    fn state(&self) -> State {
        self.state
    }
    fn set_state(&mut self, st: State) {
        self.state = st;
    }
    fn activity(&self) -> &str {
        &self.activity
    }
    fn set_activity(&mut self, act: &str) {
        self.activity = act.into();
    }
    fn replaying(&self) -> bool {
        self.replaying
    }
    fn set_replaying(&mut self, on: bool) {
        self.replaying = on;
    }
    fn live_replay(&self) -> bool {
        self.live_replay
    }
    fn is_dispatcher(&self) -> bool {
        self.dispatcher
    }
    fn effort_seen(&self) -> &str {
        &self.effort_seen
    }
    fn set_effort_seen(&mut self, effort: &str) {
        self.effort_seen = effort.into();
    }
    fn set_proc_cost(&mut self, c: f64) {
        self.cost = c;
    }
    fn set_last_at(&mut self, at: i128) {
        self.last_at = at;
    }
    fn stamp_entries_from(&mut self, from: usize) {
        let at = self.last_at;
        self.stamp_entries_at(from, at);
    }
    fn stamp_entries_at(&mut self, from: usize, at: i128) {
        self.at.resize(self.entries.len(), 0);
        for x in &mut self.at[from..] {
            *x = at;
        }
    }
    fn entries_len(&self) -> usize {
        self.entries.len()
    }
    fn adopt_session(&mut self, id: &str) {
        self.adopted = id.into();
    }
    fn wake(&mut self) {
        if self.state != State::Done && self.state != State::Background {
            return;
        }
        self.state = State::Working;
        self.activity = "Thinking".into();
    }
    fn live(&mut self) {
        if self.state == State::Starting {
            self.state = State::Working;
        }
    }
    fn think(&mut self) {
        self.activity = "Thinking".into();
        self.live();
    }
    fn say(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        self.add_entry(Entry { kind: EntryKind::Assistant, text: text.into(), ..Default::default() });
        self.activity = "Writing".into();
        self.live();
    }
    fn add_entry(&mut self, e: Entry) -> usize {
        self.entries.push(e);
        self.at.push(0);
        self.entries.len() - 1
    }
    fn clear_conversation(&mut self) {
        self.entries.clear();
        self.tool_idx.clear();
    }
    fn tool_start(&mut self, id: &str, name: &str, summary: &str, _station: &str) {
        let i = self.add_entry(Entry { id: id.into(), kind: EntryKind::Tool, tool: name.into(), text: summary.into(), ..Default::default() });
        self.tool_idx.insert(id.into(), i);
        self.activity = format!("{name} {summary}").trim().into();
        self.live();
    }
    fn tool_end(&mut self, id: &str, detail: &str, failed: bool) -> bool {
        let Some(&i) = self.tool_idx.get(id) else { return false };
        self.events.push(format!("end {id} {failed} {}", detail.trim()));
        let _ = i;
        true
    }
    fn tool_entry(&mut self, id: &str) -> Option<&mut Entry> {
        let i = *self.tool_idx.get(id)?;
        self.entries.get_mut(i)
    }
    fn has_tool(&self, id: &str) -> bool {
        self.tool_idx.contains_key(id)
    }
    fn shell_command(&mut self, id: &str, cmd: &str) {
        self.shell.push((id.into(), cmd.into()));
    }
    fn consumed(&mut self) -> bool {
        if self.unread == 0 {
            return false;
        }
        self.unread -= 1;
        true
    }
    fn ask(&mut self, p: Pending) {
        self.pending.push(p);
        if !self.replaying {
            self.state = State::NeedsYou;
        }
    }
    fn turn_end(&mut self, err_text: &str) {
        if !err_text.is_empty() {
            self.add_entry(Entry { kind: EntryKind::Error, text: err_text.into(), ..Default::default() });
        }
        self.turn_ends.push(err_text.into());
        self.state = State::Done;
        self.activity.clear();
        self.pending.clear();
        let fg: Vec<String> = self.subs.iter().filter(|(_, s)| !s.bg).map(|(k, _)| k.clone()).collect();
        for id in fg {
            self.drop_sub(&id);
        }
        if self.subs.values().any(|s| s.bg) {
            self.state = State::Background;
        }
    }
    fn wait_limit(&mut self, text: &str, at: i64) {
        self.events.push(format!("limit {at} {text}"));
    }
    fn settle(&mut self) {
        if self.state == State::Background && !self.subs.values().any(|s| s.bg) {
            self.state = State::Done;
        }
    }
    fn sub(&mut self, id: &str) -> Option<&mut Sub> {
        self.subs.get_mut(id)
    }
    fn add_sub(&mut self, s: Sub) {
        self.sub_order.push(s.id.clone());
        self.subs.insert(s.id.clone(), s);
    }
    fn drop_sub(&mut self, id: &str) {
        self.subs.remove(id);
        self.sub_order.retain(|x| x != id);
    }
    fn sub_ids(&self) -> Vec<String> {
        self.sub_order.clone()
    }
    fn sub_started_event(&mut self, kind: &str, desc: &str) {
        self.events.push(format!("sub-started {kind} {desc}"));
    }
    fn changes_soon(&mut self) {
        self.events.push("changes-soon".into());
    }
    fn claude_context(&mut self, _msg: &Value) {}
    fn claude_window(&mut self, _m: &Value) {}
    fn claude_limits(&mut self, _m: &Value) {
        self.events.push("limits".into());
    }
    fn codex_context(&mut self, _params: &Value) -> bool {
        true
    }
    fn limit_resume_at(&self, text: &str) -> Option<i64> {
        text.contains("hit your limit").then_some(42)
    }
    fn claude_compacted(&mut self, _m: &Value) -> bool {
        self.events.push("compacted".into());
        true
    }
    fn claude_peer_message(&mut self, _m: &Value) -> bool {
        false
    }
    fn widget_use(&mut self, id: &str, _input: &Value) {
        self.events.push(format!("widget {id}"));
    }
    fn widget_result(&mut self, _id: &str, _text: &str, _is_err: bool) -> bool {
        false
    }
    fn replay_widget_replies(&mut self, text: &str) -> String {
        text.into()
    }
    fn set_edit_diff(&mut self, id: &str, name: &str, _input: &Value) {
        self.diffs.push(format!("edit {id} {name}"));
    }
    fn set_patch_diff(&mut self, id: &str, _tool_result: &Value) {
        self.diffs.push(format!("patch {id}"));
    }
    fn set_codex_diffs(&mut self, id: &str, changes: &[Value]) -> bool {
        let has = changes.iter().any(|c| c.get("kind").is_some());
        if has {
            self.diffs.push(format!("codex {id}"));
        }
        has
    }
    fn set_gemini_diffs(&mut self, id: &str, _update: &Value) {
        self.diffs.push(format!("gemini {id}"));
    }
    fn new_image(&self, data: Vec<u8>) -> Option<Image> {
        Some(Image { id: "img".into(), kind: "image/png".into(), data, ..Default::default() })
    }
    fn write_proc(&mut self, v: Value) {
        self.written.push(v);
    }
}

impl crate::cloud::CloudAgent for Mock {
    fn cloud(&mut self) -> &mut crate::shim::CloudRef {
        &mut self.cloud
    }
    fn track(&mut self) -> &mut crate::cloud::CloudTrack {
        &mut self.track
    }
    fn set_pending(&mut self, p: Vec<Pending>) {
        self.pending = p;
    }
    fn set_err(&mut self, err: &str) {
        self.err = err.into();
    }
    fn turn_from_now(&mut self) {}
    fn reset_entries(&mut self) {
        self.entries.clear();
        self.at.clear();
        self.tool_idx.clear();
    }
    fn title(&self) -> String {
        "mock".into()
    }
}
