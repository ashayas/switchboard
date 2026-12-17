//! Concrete `sb_core::traits::Driver` and `DriverFactory` implementations for
//! Claude, Codex, and Gemini, plus `AgentSession` bridging `AgentInner` to
//! `crate::session::Session`.

use crate::claude;
use crate::cloud::{self, CloudAgent, CloudTrack};
use crate::codex::{self, CodexState, ThreadResult};
use crate::gemini::{self, GeminiState};
use crate::lifecycle::{self, READ_ONLY_REFUSAL};
use crate::local_host::{check_bin_local, hub_bin, start_agent_proc};
use crate::session::Session;
use crate::terminal;
use crate::util::{is, one_line, vobj, vstr};
use parking_lot::Mutex;
use sb_core::agent::Agent;
use sb_core::hub::Hub;
use sb_core::proc::{host_connected, Proc, ProcError, RpcMsg};
use sb_core::time::{clock, GoTime};
use sb_core::traits::{AgentRef, Driver, DriverFactory};
use sb_core::types::{
    CloudRef, Cue, DiffLine as CoreDiffLine, Entry, EntryKind, FileDiff as CoreFileDiff, Image,
    Limits, Meta, Pending, Queued, State, Sub,
};
use serde_json::value::RawValue;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::any::Any;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

/// Optional hooks supplied by the `switchboard` binary (or left default in standalone tests).
#[derive(Clone, Default)]
pub struct DriverHooks {
    pub mcp_args: Option<Arc<dyn Fn(&Arc<Agent>) -> Vec<String> + Send + Sync>>,
    pub mcp_url: Option<Arc<dyn Fn(&Arc<Agent>) -> String + Send + Sync>>,
    pub session_instructions: Option<Arc<dyn Fn(&Meta, bool) -> String + Send + Sync>>,
    pub dispatcher_prompt: String,
    pub session_prompt: String,
    pub is_container: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    pub runs_as_root: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    pub check_bin_remote: Option<Arc<dyn Fn(&Arc<Hub>, &str, &str, &str) -> anyhow::Result<()> + Send + Sync>>,
    pub claude_signed_in: Option<Arc<dyn Fn(&Arc<Hub>, &Meta) -> anyhow::Result<()> + Send + Sync>>,
    pub terminal_cmd: Option<Arc<dyn Fn(&str, &str) -> String + Send + Sync>>,
    pub on_changes_soon: Option<Arc<dyn Fn(&Arc<Agent>) + Send + Sync>>,
    pub on_done: Option<Arc<dyn Fn(&Arc<Agent>) + Send + Sync>>,
    pub on_alert: Option<Arc<dyn Fn(&Arc<Agent>) + Send + Sync>>,
    pub on_report: Option<Arc<dyn Fn(&Arc<Agent>, &str) + Send + Sync>>,
}

impl DriverHooks {
    fn is_container(&self, host: &str) -> bool {
        self.is_container.as_ref().is_some_and(|f| f(host))
    }

    fn runs_as_root(&self, host: &str) -> bool {
        self.runs_as_root.as_ref().is_some_and(|f| f(host))
    }

    fn mcp_args(&self, a: &Arc<Agent>) -> Vec<String> {
        self.mcp_args.as_ref().map_or_else(Vec::new, |f| f(a))
    }

    fn mcp_url(&self, a: &Arc<Agent>) -> String {
        self.mcp_url.as_ref().map_or_else(String::new, |f| f(a))
    }

    fn instructions(&self, m: &Meta, has_mcp: bool) -> String {
        self.session_instructions.as_ref().map_or_else(String::new, |f| f(m, has_mcp))
    }

    fn terminal_cmd(&self, host: &str, cmd: &str) -> String {
        match &self.terminal_cmd {
            Some(f) => f(host, cmd),
            None => terminal::terminal(host, cmd),
        }
    }
}

/// Go `driverFor`: `sb_core::traits::DriverFactory` installed via `hub.install_drivers(...)`.
pub struct Factory {
    #[allow(dead_code)]
    hub: Weak<Hub>,
    hooks: DriverHooks,
}

impl Factory {
    pub fn new(hub: &Arc<Hub>) -> Factory {
        Factory { hub: Arc::downgrade(hub), hooks: DriverHooks::default() }
    }

    pub fn with_hooks(hub: &Arc<Hub>, hooks: DriverHooks) -> Factory {
        Factory { hub: Arc::downgrade(hub), hooks }
    }
}

impl DriverFactory for Factory {
    fn driver_for(&self, provider: &str, _cloud: bool, _demo: bool) -> Arc<dyn Driver> {
        match provider {
            "codex" => Arc::new(CodexDriver::new(self.hooks.clone())),
            "gemini" => Arc::new(GeminiDriver::new(self.hooks.clone())),
            _ => Arc::new(ClaudeDriver::new(self.hooks.clone())),
        }
    }
}

/// Returns true if `a` uses `ClaudeDriver` (Go `_, ok := a.drv.(claudeDriver)`).
pub fn is_claude_driver(a: &Arc<Agent>) -> bool {
    a.drv().as_any().is::<ClaudeDriver>()
}

// ---------------------------------------------------------------------------
// Shared AgentInner -> Session / CloudAgent adapter.

enum Deferred {
    WriteProc(Arc<Proc>, Value),
    Save(Arc<Hub>),
    Flush(Arc<Agent>),
    ChangesSoon(Arc<Agent>),
    Alert(Arc<Hub>, Arc<Agent>),
    Done(Arc<Hub>, Arc<Agent>),
    Report(Arc<Hub>, Arc<Agent>, String),
    ScriptEvent(Arc<Hub>, String, Arc<Agent>, Map<String, Value>),
    DenyReadOnly(Arc<Agent>, Arc<Pending>),
    ScreenAsk(Arc<Hub>, Arc<Agent>, Arc<Pending>),
    UpdateClaudeLimits(Arc<Hub>, String, Value),
}

fn run_deferred(actions: Vec<Deferred>, hooks: &DriverHooks) {
    for act in actions {
        match act {
            Deferred::WriteProc(p, v) => {
                std::thread::spawn(move || {
                    let _ = p.write_json(&v);
                });
            }
            Deferred::Save(h) => {
                std::thread::spawn(move || h.save());
            }
            Deferred::Flush(a) => {
                std::thread::spawn(move || lifecycle::flush(&a));
            }
            Deferred::ChangesSoon(a) => {
                if let Some(f) = &hooks.on_changes_soon {
                    let f = f.clone();
                    std::thread::spawn(move || f(&a));
                }
            }
            Deferred::Alert(h, a) => {
                h.each(|v| v.cue(&a, Cue::NeedsYou));
                if let Some(f) = &hooks.on_alert {
                    let f = f.clone();
                    std::thread::spawn(move || f(&a));
                }
            }
            Deferred::Done(h, a) => {
                h.each(|v| v.cue(&a, Cue::Done));
                if let Some(f) = &hooks.on_done {
                    let f = f.clone();
                    std::thread::spawn(move || f(&a));
                }
            }
            Deferred::Report(h, a, text) => {
                if let Some(f) = &hooks.on_report {
                    let f = f.clone();
                    std::thread::spawn(move || f(&a, &text));
                } else if a.meta().parent == "dispatcher" {
                    let msg = format!("{}: {text}", a.meta().title);
                    h.mu.lock().reports.push(msg);
                }
            }
            Deferred::ScriptEvent(h, name, a, extra) => {
                h.scripts().event(&name, Some(&a), Some(extra));
            }
            Deferred::DenyReadOnly(a, p) => {
                std::thread::spawn(move || {
                    a.drv().answer(&a, &p, false, false, &BTreeMap::new(), READ_ONLY_REFUSAL);
                });
            }
            Deferred::ScreenAsk(h, a, p) => {
                let hooks2 = hooks.clone();
                std::thread::spawn(move || {
                    let why = h.scripts().screen_ask(&a, &p);
                    if !why.is_empty() {
                        {
                            let mut i = a.mu.lock();
                            let line = format!("{} {}", p.tool, p.summary).trim().to_string();
                            i.add_entry(Entry {
                                kind: EntryKind::Note,
                                text: format!("Your script denied {line}: {why}"),
                                ..Default::default()
                            });
                        }
                        a.changed();
                        a.drv().answer(&a, &p, false, false, &BTreeMap::new(), &format!("The user's script denied this: {why}"));
                        return;
                    }
                    apply_agent_event(&a, None, &hooks2, |s| {
                        s.ask_arc(p);
                        true
                    });
                });
            }
            Deferred::UpdateClaudeLimits(h, key, m) => {
                apply_claude_limits(&h, &key, &m);
            }
        }
    }
}

/// Tracks which `Agent::uid`s have had their first cloud transcript read (Go `a.cloudSeen != nil`).
static CLOUD_SEEN_INIT: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();

fn cloud_seen_init() -> &'static Mutex<HashSet<u64>> {
    CLOUD_SEEN_INIT.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Adapts a locked `&mut AgentInner` to `Session` and `CloudAgent`.
pub struct AgentSession<'a> {
    inner: &'a mut sb_core::agent::AgentInner,
    agent: &'a Arc<Agent>,
    hub: Option<Arc<Hub>>,
    proc: Option<Arc<Proc>>,
    deferred: Vec<Deferred>,
    track_shadow: Option<CloudTrack>,
    cloud_shadow: Option<CloudRef>,
}

impl<'a> AgentSession<'a> {
    fn new(
        inner: &'a mut sb_core::agent::AgentInner,
        agent: &'a Arc<Agent>,
        proc: Option<Arc<Proc>>,
    ) -> Self {
        let hub = agent.hub();
        Self {
            inner,
            agent,
            hub,
            proc,
            deferred: Vec::new(),
            track_shadow: None,
            cloud_shadow: None,
        }
    }

    fn sync_cloud_out(&mut self) {
        if let Some(c) = self.cloud_shadow.take() {
            self.inner.meta.cloud = Some(c);
        }
        if let Some(t) = self.track_shadow.take() {
            self.inner.cloud_open = t.open;
            self.inner.cloud_echo = t.echo;
            self.inner.cloud_at = t.at;
            match t.seen {
                Some(set) => {
                    self.inner.cloud_seen = set;
                    cloud_seen_init().lock().insert(self.agent.uid);
                }
                None => {
                    self.inner.cloud_seen.clear();
                    cloud_seen_init().lock().remove(&self.agent.uid);
                }
            }
        }
    }

    fn ask_arc(&mut self, p: Arc<Pending>) {
        if self.inner.meta.about.is_some() && p.questions.is_empty() {
            if self.inner.replaying {
                self.inner.replay_deny.push(p);
                return;
            }
            self.deferred.push(Deferred::DenyReadOnly(self.agent.clone(), p));
            return;
        }
        if p.questions.is_empty()
            && !self.inner.replaying
            && !p.screened.load(Ordering::SeqCst)
            && !self.is_dispatcher()
        {
            if let Some(h) = &self.hub {
                if h.scripts().has("before", "permission-request") {
                    p.screened.store(true, Ordering::SeqCst);
                    self.deferred.push(Deferred::ScreenAsk(h.clone(), self.agent.clone(), p));
                    return;
                }
            }
        }
        self.inner.pending.push(p);
        if !self.inner.replaying {
            if let Some(h) = &self.hub {
                self.deferred.push(Deferred::Alert(h.clone(), self.agent.clone()));
            }
        }
    }

    fn set_diff(&mut self, id: &str, diffs: Vec<sb_repo::diff::FileDiff>) {
        if diffs.is_empty() {
            return;
        }
        let Some(&idx) = self.inner.tool_idx.get(id) else { return };
        let core_diffs = convert_file_diffs(&diffs);
        for f in &core_diffs {
            let path = if f.path.starts_with('/') || self.inner.meta.cwd.is_empty() {
                f.path.clone()
            } else {
                format!("{}/{}", self.inner.meta.cwd.trim_end_matches('/'), f.path)
            };
            for l in &f.changed {
                self.inner.claims.add(&path, l.kind, &l.text);
            }
            if !self.inner.replaying {
                self.inner.edited.insert(f.path.clone(), true);
            }
        }
        self.inner.entries[idx].diff = core_diffs;
        if !self.inner.replaying {
            self.deferred.push(Deferred::ChangesSoon(self.agent.clone()));
        }
    }
}

/// Runs `f` inside `a.event(...)` with an `AgentSession`, then executes deferred side effects outside the lock.
pub fn apply_agent_event(
    a: &Arc<Agent>,
    p: Option<&Arc<Proc>>,
    hooks: &DriverHooks,
    f: impl FnOnce(&mut AgentSession<'_>) -> bool,
) {
    let mut deferred = Vec::new();
    a.event(|inner| {
        let mut s = AgentSession::new(inner, a, p.cloned());
        let changed = f(&mut s);
        s.sync_cloud_out();
        deferred = std::mem::take(&mut s.deferred);
        changed
    });
    run_deferred(deferred, hooks);
}

/// Applies a cloud reading directly to `a` under `a.mu` and returns the `CloudEvent`.
pub fn apply_cloud_on_agent(a: &Arc<Agent>, r: &cloud::CloudRead, hooks: &DriverHooks) -> cloud::CloudEvent {
    let (ev, deferred) = {
        let mut inner = a.mu.lock();
        let mut s = AgentSession::new(&mut inner, a, None);
        let ev = cloud::apply_claude_cloud(&mut s, r);
        s.sync_cloud_out();
        (ev, std::mem::take(&mut s.deferred))
    };
    run_deferred(deferred, hooks);
    ev
}

fn go_time_from_nanos(ns: i128) -> GoTime {
    let secs = ns.div_euclid(1_000_000_000) as i64;
    let rem = ns.rem_euclid(1_000_000_000) as u32;
    GoTime::from_unix(secs, rem)
}

impl Session for AgentSession<'_> {
    fn state(&self) -> State {
        self.inner.state
    }
    fn set_state(&mut self, st: State) {
        self.inner.state = st;
    }
    fn activity(&self) -> &str {
        &self.inner.activity
    }
    fn set_activity(&mut self, act: &str) {
        self.inner.activity = act.into();
    }
    fn replaying(&self) -> bool {
        self.inner.replaying
    }
    fn set_replaying(&mut self, on: bool) {
        self.inner.replaying = on;
    }
    fn live_replay(&self) -> bool {
        self.inner.live_replay
    }
    fn is_dispatcher(&self) -> bool {
        self.hub.as_ref().is_some_and(|h| Arc::ptr_eq(&h.dispatcher, self.agent))
    }
    fn effort_seen(&self) -> &str {
        &self.inner.effort_seen
    }
    fn set_effort_seen(&mut self, effort: &str) {
        self.inner.effort_seen = effort.into();
    }
    fn set_proc_cost(&mut self, c: f64) {
        self.inner.proc_cost = c;
        self.inner.cost = self.inner.cost_base + c;
    }
    fn set_last_at(&mut self, at: i128) {
        self.inner.last_at = go_time_from_nanos(at);
    }
    fn stamp_entries_from(&mut self, from: usize) {
        let at = self.inner.last_at;
        for e in &mut self.inner.entries[from..] {
            e.at = at;
        }
    }
    fn stamp_entries_at(&mut self, from: usize, at: i128) {
        let t = go_time_from_nanos(at);
        for e in &mut self.inner.entries[from..] {
            e.at = t;
        }
    }
    fn entries_len(&self) -> usize {
        self.inner.entries.len()
    }

    fn adopt_session(&mut self, id: &str) {
        if !self.inner.resetting || id.is_empty() {
            return;
        }
        self.inner.resetting = false;
        if id != self.inner.meta.id {
            self.inner.meta.id = id.into();
            if let Some(h) = &self.hub {
                self.deferred.push(Deferred::Save(h.clone()));
            }
        }
    }

    fn wake(&mut self) {
        self.inner.wake();
    }
    fn live(&mut self) {
        self.inner.live();
    }
    fn think(&mut self) {
        self.inner.think();
    }
    fn say(&mut self, text: &str) {
        self.inner.say(text);
    }
    fn add_entry(&mut self, e: Entry) -> usize {
        self.inner.add_entry(e)
    }
    fn clear_conversation(&mut self) {
        self.inner.clear_conversation();
    }

    fn tool_start(&mut self, id: &str, name: &str, summary: &str, station: &str) {
        let mut e = Entry {
            id: id.into(),
            kind: EntryKind::Tool,
            tool: name.into(),
            text: summary.into(),
            ..Default::default()
        };
        if !self.inner.replaying {
            e.start = GoTime::now();
        }
        let idx = self.inner.add_entry(e);
        self.inner.tool_idx.insert(id.into(), idx);
        self.inner.activity = format!("{name} {summary}").trim().to_string();
        if !self.inner.replaying {
            self.inner.station = station.into();
        }
        self.inner.live();
    }

    fn tool_end(&mut self, id: &str, detail: &str, failed: bool) -> bool {
        let Some(&idx) = self.inner.tool_idx.get(id) else { return false };
        self.inner.entries[idx].detail = trim_lines(detail, 12, 1200);
        self.inner.entries[idx].failed = failed;
        if !self.inner.entries[idx].start.is_zero() {
            self.inner.entries[idx].end = GoTime::now();
        }
        self.inner.entries[idx].rev += 1;
        if self.inner.state == State::Working {
            self.inner.activity = "Thinking".into();
        }
        if !self.inner.replaying {
            self.deferred.push(Deferred::ChangesSoon(self.agent.clone()));
        }
        true
    }

    fn tool_entry(&mut self, id: &str) -> Option<&mut Entry> {
        let idx = *self.inner.tool_idx.get(id)?;
        self.inner.entries.get_mut(idx)
    }

    fn has_tool(&self, id: &str) -> bool {
        self.inner.tool_idx.contains_key(id)
    }

    fn shell_command(&mut self, _id: &str, _cmd: &str) {}

    fn consumed(&mut self) -> bool {
        self.inner.consumed()
    }

    fn ask(&mut self, p: Pending) {
        self.ask_arc(Arc::new(p));
    }

    fn turn_end(&mut self, err_text: &str) {
        if !err_text.is_empty() {
            self.inner.add_entry(Entry { kind: EntryKind::Error, text: err_text.into(), ..Default::default() });
        }
        let compacted = self.inner.compacting;
        self.inner.compacting = false;
        if !compacted {
            self.inner.idle_from = clock::now();
            self.inner.idle_compacted = false;
        }
        self.inner.state = State::Done;
        self.inner.activity.clear();
        self.inner.pending.clear();
        self.inner.station.clear();
        self.inner.turn.clear();
        self.inner.turn_msgs.clear();
        self.inner.clear_subs();
        if self.inner.has_background() {
            self.inner.state = State::Background;
        }
        if self.inner.replaying {
            self.inner.replay_ended = true;
            return;
        }
        self.inner.edited.clear();
        if !self.inner.unread.is_empty() {
            self.inner.state = State::Working;
            self.inner.activity = "Thinking".into();
            self.inner.station = "Think".into();
            self.inner.turn_from = GoTime::now();
            let all: Vec<Queued> = self.inner.unread.iter().flatten().cloned().collect();
            self.inner.meta.turn_by = sb_core::agent::turn_source(&all).into();
            if self.inner.editing == 0 && !self.inner.queue.is_empty() {
                self.deferred.push(Deferred::Flush(self.agent.clone()));
            }
            return;
        }
        if self.inner.editing == 0 && !self.inner.queue.is_empty() {
            self.deferred.push(Deferred::Flush(self.agent.clone()));
            return;
        }
        if compacted {
            return;
        }
        if self.inner.state == State::Background {
            if sb_core::agent::user_turn(&self.inner.meta.turn_by) {
                return;
            }
            if let Some(h) = &self.hub {
                let by = sb_core::agent::turn_by_report(&self.inner.meta.turn_by);
                let msg = format!("finished its turn{by}, waiting on background work");
                self.deferred.push(Deferred::Report(h.clone(), self.agent.clone(), msg));
            }
            return;
        }
        self.inner.meta.finished = clock::now();
        if let Some(h) = &self.hub {
            self.deferred.push(Deferred::Save(h.clone()));
            self.deferred.push(Deferred::Done(h.clone(), self.agent.clone()));
        }
    }

    fn wait_limit(&mut self, text: &str, at: i64) {
        self.inner.add_entry(Entry { kind: EntryKind::Error, text: text.into(), ..Default::default() });
        if !self.inner.queue.is_empty() || !self.inner.unread.is_empty() {
            self.turn_end("");
            return;
        }
        self.inner.state = State::Waiting;
        self.inner.meta.resume_at = GoTime::from_unix(at, 0);
        self.inner.activity.clear();
        self.inner.pending.clear();
        self.inner.station.clear();
        self.inner.turn.clear();
        self.inner.clear_subs();
        if let Some(h) = &self.hub {
            self.deferred.push(Deferred::Save(h.clone()));
        }
    }

    fn settle(&mut self) {
        self.inner.settle();
    }

    fn sub(&mut self, id: &str) -> Option<&mut Sub> {
        self.inner.subs.get_mut(id)
    }

    fn add_sub(&mut self, mut s: Sub) {
        if s.start.is_zero() {
            s.start = GoTime::now();
        }
        self.inner.sub_order.push(s.id.clone());
        self.inner.subs.insert(s.id.clone(), s);
    }

    fn drop_sub(&mut self, id: &str) {
        if let Some(s) = self.inner.subs.remove(id) {
            if let Some(h) = &self.hub {
                let mut extra = Map::new();
                extra.insert("kind".into(), json!({"kw": s.kind}));
                extra.insert("desc".into(), json!(s.desc));
                self.deferred.push(Deferred::ScriptEvent(
                    h.clone(),
                    "sub-finished".into(),
                    self.agent.clone(),
                    extra,
                ));
            }
        }
        self.inner.sub_order.retain(|x| x != id);
    }

    fn sub_ids(&self) -> Vec<String> {
        self.inner.sub_order.clone()
    }

    fn sub_started_event(&mut self, kind: &str, desc: &str) {
        if let Some(h) = &self.hub {
            let mut extra = Map::new();
            extra.insert("kind".into(), json!({"kw": kind}));
            extra.insert("desc".into(), json!(desc));
            self.deferred.push(Deferred::ScriptEvent(
                h.clone(),
                "sub-started".into(),
                self.agent.clone(),
                extra,
            ));
        }
    }

    fn changes_soon(&mut self) {
        self.deferred.push(Deferred::ChangesSoon(self.agent.clone()));
    }

    fn claude_context(&mut self, msg: &Value) {
        if let Some(n) = sb_core::usage::claude_context_used(msg) {
            self.inner.ctx_used = n;
        }
    }

    fn claude_window(&mut self, m: &Value) {
        if let Some(w) = sb_core::usage::claude_context_window(m) {
            self.inner.ctx_window = w;
        }
    }

    fn claude_limits(&mut self, m: &Value) {
        if let Some(h) = &self.hub {
            let key = sb_core::accounts::account_key(
                &self.inner.meta.provider,
                &self.inner.meta.host,
                &self.inner.meta.account,
            );
            self.deferred.push(Deferred::UpdateClaudeLimits(h.clone(), key, m.clone()));
        }
    }

    fn codex_context(&mut self, params: &Value) -> bool {
        let Some((used, win)) = sb_core::usage::codex_context(params) else { return false };
        let mut changed = false;
        if used > 0 && used != self.inner.ctx_used {
            self.inner.ctx_used = used;
            changed = true;
        }
        if let Some(w) = win {
            if w != self.inner.ctx_window {
                self.inner.ctx_window = w;
                changed = true;
            }
        }
        changed
    }

    fn limit_resume_at(&self, text: &str) -> Option<i64> {
        let now = clock::now().0;
        sb_core::limits::limit_resume_at(text, &now).map(|t| t.timestamp())
    }

    fn claude_compacted(&mut self, m: &Value) -> bool {
        let Some(obj) = m.as_object() else { return false };
        self.inner.claude_compacted(obj)
    }

    fn claude_peer_message(&mut self, m: &Value) -> bool {
        let origin = vobj(m, "origin");
        if !is(origin, "kind", "peer") {
            return false;
        }
        let mut name = vstr(origin, "name");
        let body = vstr(origin, "body");
        if !self.is_dispatcher() || body.trim().is_empty() {
            return true;
        }
        if name.is_empty() {
            name = vstr(origin, "from");
        }
        self.inner.add_entry(Entry {
            kind: EntryKind::User,
            text: format!("Message from session {name}, not typed by the user:\n\n{body}"),
            from: format!("{}{name}", sb_core::agent::SESSION_ORIGIN),
            ..Default::default()
        });
        if !self.inner.replaying && self.inner.meta.turn_by == "background" {
            self.inner.meta.turn_by = "session".into();
        }
        true
    }

    fn widget_use(&mut self, id: &str, input: &Value) {
        if let Some(obj) = input.as_object() {
            self.inner.widget_uses.insert(id.into(), obj.clone());
        }
    }

    fn widget_result(&mut self, _id: &str, _text: &str, _is_err: bool) -> bool {
        false
    }

    fn replay_widget_replies(&mut self, text: &str) -> String {
        text.to_string()
    }

    fn set_edit_diff(&mut self, id: &str, name: &str, input: &Value) {
        let ds = sb_repo::diff::claude_edit_diff(name, input);
        self.set_diff(id, ds);
    }

    fn set_patch_diff(&mut self, id: &str, tool_result: &Value) {
        let ds = sb_repo::diff::claude_patch_diff(tool_result);
        self.set_diff(id, ds);
    }

    fn set_codex_diffs(&mut self, id: &str, changes: &[Value]) -> bool {
        let ds = sb_repo::diff::codex_change_diffs(changes);
        if ds.is_empty() {
            return false;
        }
        self.set_diff(id, ds);
        true
    }

    fn set_gemini_diffs(&mut self, id: &str, update: &Value) {
        let ds = sb_repo::diff::gemini_diffs(update);
        self.set_diff(id, ds);
    }

    fn new_image(&self, data: Vec<u8>) -> Option<Image> {
        let kind = detect_image_mime(&data)?;
        let mut h = Sha256::new();
        h.update(&data);
        let id = hex::encode(&h.finalize()[..8]);
        Some(Image { id, kind: kind.into(), data, ..Default::default() })
    }

    fn write_proc(&mut self, v: Value) {
        if let Some(p) = &self.proc {
            self.deferred.push(Deferred::WriteProc(p.clone(), v));
        }
    }
}

impl CloudAgent for AgentSession<'_> {
    fn cloud(&mut self) -> &mut CloudRef {
        if self.cloud_shadow.is_none() {
            self.cloud_shadow = Some(self.inner.meta.cloud.clone().unwrap_or_default());
        }
        self.cloud_shadow.as_mut().unwrap()
    }

    fn track(&mut self) -> &mut CloudTrack {
        if self.track_shadow.is_none() {
            let initialized = cloud_seen_init().lock().contains(&self.agent.uid);
            let seen = if initialized { Some(self.inner.cloud_seen.clone()) } else { None };
            self.track_shadow = Some(CloudTrack {
                open: self.inner.cloud_open.clone(),
                echo: self.inner.cloud_echo.clone(),
                seen,
                at: self.inner.cloud_at.clone(),
            });
        }
        self.track_shadow.as_mut().unwrap()
    }

    fn set_pending(&mut self, p: Vec<Pending>) {
        self.inner.pending = p.into_iter().map(Arc::new).collect();
    }

    fn set_err(&mut self, err: &str) {
        self.inner.err = err.into();
    }

    fn turn_from_now(&mut self) {
        self.inner.turn_from = GoTime::now();
    }

    fn reset_entries(&mut self) {
        self.inner.entries.clear();
        self.inner.tool_idx.clear();
        self.inner.widgets = None;
    }

    fn title(&self) -> String {
        self.inner.meta.title.clone()
    }
}

// ---------------------------------------------------------------------------
// ClaudeDriver

pub struct ClaudeDriver {
    hooks: DriverHooks,
}

impl ClaudeDriver {
    pub fn new(hooks: DriverHooks) -> Self {
        Self { hooks }
    }
}

impl Driver for ClaudeDriver {
    fn steers_mid_turn(&self) -> bool {
        true
    }

    fn launch(&self, a: &AgentRef) -> anyhow::Result<Arc<Proc>> {
        let hub = a.hub().ok_or_else(|| anyhow::anyhow!("no hub"))?;
        let (m, extra_fn) = {
            let i = a.mu.lock();
            (i.meta.clone(), i.extra_args.clone())
        };
        if m.host.is_empty() {
            check_bin_local(&hub, "claude")?;
        } else if let Some(f) = &self.hooks.check_bin_remote {
            f(&hub, &m.host, &m.account, "claude")?;
        }
        if !m.host.is_empty() {
            if let Some(f) = &self.hooks.claude_signed_in {
                f(&hub, &m)?;
            }
        }
        if m.mode == "bypassPermissions" && self.hooks.is_container(&m.host) && self.hooks.runs_as_root(&m.host) {
            anyhow::bail!("{}", claude::bypass_as_root_error(&m.host));
        }
        let mut extra = match extra_fn {
            Some(f) => f(),
            None => self.hooks.mcp_args(a),
        };
        if m.host.is_empty() && hub.settings().chrome {
            extra.push("--chrome".into());
        }
        let args = claude::claude_args(&m, &extra);
        let bin = hub_bin(&hub, &m.host, "claude");
        let a_weak = Arc::downgrade(a);
        let hooks = self.hooks.clone();
        let res = start_agent_proc(
            a,
            &bin,
            &args,
            Arc::new(move |p, line| {
                let Ok(msg) = serde_json::from_slice::<Value>(line) else { return };
                if !msg.is_object() {
                    return;
                }
                let Some(a) = a_weak.upgrade() else { return };
                apply_agent_event(&a, Some(p), &hooks, |s| claude::apply(s, true, &msg));
            }),
        );
        if m.host.is_empty() {
            if let Some(cfg) = claude::mcp_config_arg(&args).map(str::to_string) {
                match &res {
                    Err(_) => {
                        let _ = std::fs::remove_file(&cfg);
                    }
                    Ok(p) => {
                        let p2 = p.clone();
                        std::thread::spawn(move || {
                            p2.done.wait();
                            let _ = std::fs::remove_file(&cfg);
                        });
                    }
                }
            }
        }
        res
    }

    fn send(&self, a: &AgentRef, text: &str, imgs: &[Image]) -> anyhow::Result<()> {
        let p = a.proc().ok_or_else(|| anyhow::anyhow!("the process exited"))?;
        p.write_json(&claude::user_message(text, imgs))
    }

    fn interrupt(&self, a: &AgentRef) {
        if let Some(p) = a.proc() {
            let _ = p.write_json(&claude::control_request(claude::interrupt_request()));
        }
    }

    fn answer(
        &self,
        a: &AgentRef,
        p: &Arc<Pending>,
        allow: bool,
        always: bool,
        answers: &BTreeMap<String, String>,
        reason: &str,
    ) {
        let ans = (!p.questions.is_empty() || !answers.is_empty()).then_some(answers);
        let body = claude::answer_response(p, allow, always, ans, reason);
        if let Some(pr) = a.proc() {
            let _ = pr.write_json(&body);
        }
    }

    fn set_mode(&self, a: &AgentRef, mode: &str) {
        if let Some(p) = a.proc() {
            let _ = p.write_json(&claude::control_request(claude::set_mode_request(mode)));
        }
    }

    fn set_effort(&self, a: &AgentRef, effort: &str) {
        if let Some(p) = a.proc() {
            for req in claude::set_effort_requests(effort) {
                let _ = p.write_json(&claude::control_request(req));
            }
        }
    }

    fn history(&self, a: &AgentRef) {
        let hub = a.hub();
        let m = a.meta();
        if !m.host.is_empty() {
            return;
        }
        let path = claude_transcript_file_local(hub.as_ref(), &m);
        let Ok(b) = std::fs::read(&path) else { return };
        let mut inner = a.mu.lock();
        let mut s = AgentSession::new(&mut inner, a, None);
        claude::replay(&mut s, &b);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Go `claudeConfigDir` for a local session.
pub fn claude_config_dir_local(hub: Option<&Arc<Hub>>, m: &Meta) -> String {
    let env = hub
        .map(|h| {
            let set = h.settings();
            sb_core::accounts::account_env(set.accounts_on(&m.host), &m.account, sb_core::accounts::expand_home)
        })
        .unwrap_or_default();
    claude::local_config_dir(&env)
}

/// Go `claudeTranscriptFile` for a local session.
pub fn claude_transcript_file_local(hub: Option<&Arc<Hub>>, m: &Meta) -> String {
    let real = sb_repo::real_path(Path::new(&m.cwd)).to_string_lossy().into_owned();
    let dir = claude::claude_project_dir_in(&claude_config_dir_local(hub, m), &real);
    Path::new(&dir).join(format!("{}.jsonl", m.id)).to_string_lossy().into_owned()
}

/// Go `transcriptCache`.
pub fn transcript_cache(m: &Meta) -> String {
    let Ok(base) = sb_platform::data_dir() else { return String::new() };
    base.join("switchboard")
        .join("transcripts")
        .join(sb_repo::slug(&m.host))
        .join(format!("{}.jsonl", m.id))
        .to_string_lossy()
        .into_owned()
}

// ---------------------------------------------------------------------------
// CodexDriver

pub struct CodexDriver {
    hooks: DriverHooks,
    state: Arc<Mutex<CodexState>>,
}

impl CodexDriver {
    pub fn new(hooks: DriverHooks) -> Self {
        Self { hooks, state: Arc::new(Mutex::new(CodexState::default())) }
    }

    fn handle(&self, a: &Arc<Agent>, p: &Arc<Proc>, msg: RpcMsg) {
        let params: Value = msg
            .params
            .as_deref()
            .and_then(|r| serde_json::from_str(r.get()).ok())
            .unwrap_or(Value::Null);
        if let Some(raw_id) = msg.id.as_deref() {
            let id_val: Value = serde_json::from_str(raw_id.get()).unwrap_or(Value::Null);
            let st = self.state.clone();
            match codex::request(&msg.method, id_val, &params, &|item_id| {
                st.lock().files.get(item_id).cloned().unwrap_or_default()
            }) {
                codex::Request::Ask(pd) => {
                    apply_agent_event(a, Some(p), &self.hooks, |s| {
                        s.ask(pd);
                        true
                    });
                }
                codex::Request::Reply(res) => {
                    let _ = p.reply(raw_id, res);
                }
                codex::Request::ReplyError(err) => {
                    let _ = p.reply_error(raw_id, &err);
                }
            }
            return;
        }
        let (thread, key) = {
            let i = a.mu.lock();
            (
                i.meta.thread.clone(),
                sb_core::accounts::account_key(&i.meta.provider, &i.meta.host, &i.meta.account),
            )
        };
        match codex::classify_note(&msg.method, params, &thread) {
            codex::Note::Ignore => {}
            codex::Note::Limits(_) => {
                if let (Some(h), Some(raw)) = (a.hub(), msg.params.as_deref()) {
                    apply_codex_limits(&h, &key, raw.get().as_bytes());
                }
            }
            codex::Note::Event(method, params) => {
                let st = self.state.clone();
                apply_agent_event(a, Some(p), &self.hooks, |s| {
                    let mut st = st.lock();
                    let mut new_turn: Option<String> = None;
                    let changed = codex::apply_note(&mut st, s, &method, &params, &mut |t| {
                        new_turn = Some(t.to_string());
                    });
                    if let Some(t) = new_turn {
                        s.inner.turn = t;
                    }
                    changed
                });
            }
        }
    }
}

impl Driver for CodexDriver {
    fn launch(&self, a: &AgentRef) -> anyhow::Result<Arc<Proc>> {
        let hub = a.hub().ok_or_else(|| anyhow::anyhow!("no hub"))?;
        let m = a.meta();
        if m.host.is_empty() {
            check_bin_local(&hub, "codex")?;
        } else if let Some(f) = &self.hooks.check_bin_remote {
            f(&hub, &m.host, &m.account, "codex")?;
        }
        let mcp_url = self.hooks.mcp_url(a);
        let bin = hub_bin(&hub, &m.host, "codex");
        let a_weak = Arc::downgrade(a);
        let drv = CodexDriver { hooks: self.hooks.clone(), state: self.state.clone() };
        let p = start_agent_proc(
            a,
            &bin,
            &["app-server".to_string()],
            Arc::new(move |p, line| {
                let (msg, ok) = p.route(line);
                if ok {
                    if let Some(a) = a_weak.upgrade() {
                        drv.handle(&a, p, msg);
                    }
                }
            }),
        )?;
        let fail = |e: anyhow::Error| -> anyhow::Result<Arc<Proc>> {
            p.stop();
            Err(e)
        };
        let connected = connected_fn(a, &m.host);
        if let Err(e) = p.call("initialize", codex::initialize_params(), Duration::from_secs(30), connected.clone()) {
            return fail(e);
        }
        let _ = p.notify("initialized", Value::Null);
        if let Ok(Some(raw)) = p.call("account/read", codex::account_read_params(), Duration::from_secs(30), connected.clone()) {
            if let Ok(v) = serde_json::from_str::<Value>(raw.get()) {
                if codex::needs_login(&v) {
                    let set = hub.settings();
                    let env = sb_core::accounts::account_env(
                        set.accounts_on(&m.host),
                        &m.account,
                        sb_core::accounts::expand_home,
                    );
                    let remote = terminal::agent_command(&m.host, &env, "codex", "login --device-auth");
                    return fail(anyhow::anyhow!(terminal::login_hint("Codex", &m.host, &remote, "codex login")));
                }
            }
        }
        // Read rate limits asynchronously.
        {
            let p2 = p.clone();
            let h2 = hub.clone();
            let key = sb_core::accounts::account_key(&m.provider, &m.host, &m.account);
            let conn2 = connected.clone();
            std::thread::spawn(move || {
                if let Ok(Some(raw)) = p2.call("account/rateLimits/read", Value::Null, Duration::from_secs(30), conn2) {
                    apply_codex_limits(&h2, &key, raw.get().as_bytes());
                }
            });
        }
        let dispatcher_prompt = a.is_dispatcher().then_some(self.hooks.dispatcher_prompt.as_str());
        let instr = self.hooks.instructions(&m, !mcp_url.is_empty());
        let mut params = codex::codex_params(
            &m,
            &mcp_url,
            self.hooks.is_container(&m.host),
            &self.hooks.session_prompt,
            dispatcher_prompt,
            &instr,
        );
        let method = if !m.thread.is_empty() {
            params.insert("threadId".into(), json!(m.thread));
            "thread/resume"
        } else {
            "thread/start"
        };
        let raw = match p.call(method, Value::Object(params), Duration::from_secs(60), connected) {
            Ok(Some(raw)) => raw,
            Ok(None) => return fail(anyhow::anyhow!("Codex returned no thread")),
            Err(e) => return fail(anyhow::anyhow!("start a Codex thread: {e}")),
        };
        let res: ThreadResult = match serde_json::from_str::<ThreadResult>(raw.get()) {
            Ok(r) if !r.thread.id.is_empty() => r,
            _ => return fail(anyhow::anyhow!("Codex returned no thread")),
        };
        {
            let mut i = a.mu.lock();
            i.meta.thread = res.thread.id;
            i.effort_seen = res.effort.unwrap_or_default();
            if i.entries.len() <= 1 {
                if let Some(turns) = res.thread.turns.as_deref().filter(|t| !t.is_empty()) {
                    let cur = std::mem::take(&mut i.entries);
                    let mut st = self.state.lock();
                    let mut s = AgentSession::new(&mut i, a, None);
                    codex::replay_turns(&mut st, &mut s, turns);
                    i.entries.extend(cur);
                    i.tool_idx.clear();
                }
            }
        }
        let h2 = hub.clone();
        std::thread::spawn(move || h2.save());
        Ok(p)
    }

    fn send(&self, a: &AgentRef, text: &str, imgs: &[Image]) -> anyhow::Result<()> {
        let (m, effort, p) = {
            let i = a.mu.lock();
            (i.meta.clone(), i.meta.effort.clone(), i.p.clone())
        };
        let p = p.ok_or_else(|| anyhow::anyhow!("the process exited"))?;
        let (approval, sandbox) = codex::codex_policy_for(&m, self.hooks.is_container(&m.host));
        let mut paths = Vec::with_capacity(imgs.len());
        for im in imgs {
            paths.push(image_file(&image_dir(), im)?);
        }
        let input = codex::codex_input(text, &paths);
        let params = codex::turn_start_params(&m.thread, approval, sandbox, input, &effort);
        let raw = p.call("turn/start", params, Duration::from_secs(60), connected_fn(a, &m.host))?;
        let turn_id = raw
            .as_deref()
            .and_then(|r| serde_json::from_str::<Value>(r.get()).ok())
            .and_then(|v| v["turn"]["id"].as_str().map(str::to_string))
            .unwrap_or_default();
        let mut i = a.mu.lock();
        if i.turn.is_empty() && i.state != State::Done {
            i.turn = turn_id;
        }
        if !effort.is_empty() {
            i.effort_seen = effort;
        }
        Ok(())
    }

    fn interrupt(&self, a: &AgentRef) {
        let (thread, turn, host, p) = {
            let i = a.mu.lock();
            (i.meta.thread.clone(), i.turn.clone(), i.meta.host.clone(), i.p.clone())
        };
        if let Some(p) = p {
            if !turn.is_empty() {
                let conn = connected_fn(a, &host);
                std::thread::spawn(move || {
                    let _ = p.call("turn/interrupt", codex::interrupt_params(&thread, &turn), Duration::from_secs(30), conn);
                });
            }
        }
    }

    fn answer(
        &self,
        a: &AgentRef,
        pd: &Arc<Pending>,
        allow: bool,
        always: bool,
        answers: &BTreeMap<String, String>,
        reason: &str,
    ) {
        let Some(p) = a.proc() else { return };
        let ans = (!answers.is_empty() || !pd.questions.is_empty()).then_some(answers);
        let Some((id, result)) = codex::answer(pd, allow, always, ans, reason) else { return };
        if let Ok(raw_id) = value_to_raw(&id) {
            let _ = p.reply(&raw_id, result);
        }
    }

    fn set_mode(&self, _a: &AgentRef, _mode: &str) {}
    fn set_effort(&self, _a: &AgentRef, _effort: &str) {}
    fn history(&self, _a: &AgentRef) {}

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------------------------------------------------------------------------
// GeminiDriver

pub struct GeminiDriver {
    hooks: DriverHooks,
    state: Arc<Mutex<GeminiState>>,
}

impl GeminiDriver {
    pub fn new(hooks: DriverHooks) -> Self {
        Self { hooks, state: Arc::new(Mutex::new(GeminiState::default())) }
    }

    fn handle(&self, a: &Arc<Agent>, p: &Arc<Proc>, msg: RpcMsg) {
        let params: Value = msg
            .params
            .as_deref()
            .and_then(|r| serde_json::from_str(r.get()).ok())
            .unwrap_or(Value::Null);
        match msg.method.as_str() {
            "session/update" => {
                let up = vobj(&params, "update").clone();
                let st = self.state.clone();
                let dp = self.hooks.dispatcher_prompt.clone();
                apply_agent_event(a, Some(p), &self.hooks, |s| st.lock().update(s, &up, &dp));
            }
            "session/request_permission" => {
                let id_val = msg
                    .id
                    .as_deref()
                    .and_then(|r| serde_json::from_str(r.get()).ok())
                    .unwrap_or(Value::Null);
                let pd = gemini::permission_pending(id_val, &params);
                let st = self.state.clone();
                apply_agent_event(a, Some(p), &self.hooks, |s| {
                    st.lock().flush(s);
                    s.ask(pd);
                    true
                });
            }
            _ => {
                if let Some(raw_id) = msg.id.as_deref() {
                    let _ = p.reply_error(raw_id, &format!("switchboard does not handle {}", msg.method));
                }
            }
        }
    }

    fn prompt_done(&self, a: &Arc<Agent>, raw: Option<Box<RawValue>>, err: Option<anyhow::Error>) {
        let exited = err
            .as_ref()
            .is_some_and(|e| matches!(e.downcast_ref::<ProcError>(), Some(ProcError::Exited | ProcError::CallExited(_))));
        let err_str = err.as_ref().map(|e| e.to_string());
        let res_val = raw
            .as_deref()
            .and_then(|r| serde_json::from_str::<Value>(r.get()).ok())
            .unwrap_or(Value::Null);
        let st = self.state.clone();
        apply_agent_event(a, None, &self.hooks, |s| {
            st.lock().flush(s);
            let Some(err_text) = gemini::prompt_done_error(err_str.as_deref(), exited, &res_val) else {
                return false;
            };
            s.turn_end(&err_text);
            true
        });
    }
}

impl Driver for GeminiDriver {
    fn launch(&self, a: &AgentRef) -> anyhow::Result<Arc<Proc>> {
        let hub = a.hub().ok_or_else(|| anyhow::anyhow!("no hub"))?;
        let m = a.meta();
        if m.host.is_empty() {
            check_bin_local(&hub, "gemini")?;
        } else if let Some(f) = &self.hooks.check_bin_remote {
            f(&hub, &m.host, &m.account, "gemini")?;
        }
        let args = gemini::gemini_args(&m.model);
        let mcp_url = self.hooks.mcp_url(a);
        let bin = hub_bin(&hub, &m.host, "gemini");
        let a_weak = Arc::downgrade(a);
        let drv = GeminiDriver { hooks: self.hooks.clone(), state: self.state.clone() };
        let p = start_agent_proc(
            a,
            &bin,
            &args,
            Arc::new(move |p, line| {
                let (msg, ok) = p.route(line);
                if ok {
                    if let Some(a) = a_weak.upgrade() {
                        drv.handle(&a, p, msg);
                    }
                }
            }),
        )?;
        p.rpc_tag.store(true, Ordering::SeqCst);
        let fail = |e: anyhow::Error| -> anyhow::Result<Arc<Proc>> {
            p.stop();
            Err(e)
        };
        let conn = connected_fn(a, &m.host);
        let raw = match p.call("initialize", gemini::initialize_params(), Duration::from_secs(60), conn.clone()) {
            Ok(r) => r,
            Err(e) => return fail(e),
        };
        let init_val = raw
            .as_deref()
            .and_then(|r| serde_json::from_str::<Value>(r.get()).ok())
            .unwrap_or(Value::Null);
        let servers = gemini::gemini_servers(&mcp_url, gemini::mcp_http(&init_val));
        let mut session = m.thread.clone();
        if !session.is_empty() {
            let cur = {
                let mut i = a.mu.lock();
                let cur = std::mem::take(&mut i.entries);
                i.replaying = true;
                self.state.lock().loading = true;
                cur
            };
            let res = p.call(
                "session/load",
                json!({"sessionId": session, "cwd": m.cwd, "mcpServers": servers}),
                Duration::from_secs(120),
                conn.clone(),
            );
            {
                let mut i = a.mu.lock();
                {
                    let mut st = self.state.lock();
                    let mut s = AgentSession::new(&mut i, a, None);
                    st.flush(&mut s);
                    st.loading = false;
                }
                i.replaying = false;
                if cur.len() <= 1 {
                    i.entries.extend(cur);
                } else {
                    i.entries = cur;
                }
                i.tool_idx.clear();
            }
            if res.is_err() {
                session.clear();
            }
        }
        if session.is_empty() {
            let raw = match p.call(
                "session/new",
                json!({"cwd": m.cwd, "mcpServers": servers}),
                Duration::from_secs(120),
                conn.clone(),
            ) {
                Ok(r) => r,
                Err(e) => {
                    let term = self.hooks.terminal_cmd(&m.host, "gemini");
                    return fail(anyhow::anyhow!("{}", gemini::session_new_error(&e.to_string(), &m.host, &term)));
                }
            };
            let sid = raw
                .as_deref()
                .and_then(|r| serde_json::from_str::<Value>(r.get()).ok())
                .and_then(|v| v["sessionId"].as_str().map(str::to_string))
                .unwrap_or_default();
            if sid.is_empty() {
                return fail(anyhow::anyhow!("Gemini returned no session"));
            }
            session = sid;
            let has_servers = servers.as_array().is_some_and(|v| !v.is_empty());
            let intro = if a.is_dispatcher() {
                self.hooks.dispatcher_prompt.clone()
            } else {
                self.hooks.instructions(&m, has_servers)
            };
            self.state.lock().intro = intro;
        }
        a.mu.lock().meta.thread = session.clone();
        let h2 = hub.clone();
        std::thread::spawn(move || h2.save());
        let mode = gemini::gemini_mode(&m.mode);
        if mode != "default" {
            if p.call(
                "session/set_mode",
                json!({"sessionId": session, "modeId": mode}),
                Duration::from_secs(30),
                conn,
            )
            .is_err()
            {
                if m.about.is_some() {
                    return fail(anyhow::anyhow!("{}", gemini::PLAN_REFUSED));
                }
                let text = gemini::mode_refused(mode);
                a.event(|i| {
                    i.add_entry(Entry { kind: EntryKind::Error, text, ..Default::default() });
                    true
                });
            }
        }
        Ok(p)
    }

    fn send(&self, a: &AgentRef, text: &str, imgs: &[Image]) -> anyhow::Result<()> {
        let (session, host, p) = {
            let i = a.mu.lock();
            (i.meta.thread.clone(), i.meta.host.clone(), i.p.clone())
        };
        let p = p.ok_or_else(|| anyhow::anyhow!("the process exited"))?;
        let full_text = self.state.lock().take_intro(text);
        let prompt = gemini::gemini_prompt(&full_text, imgs);
        let drv = GeminiDriver { hooks: self.hooks.clone(), state: self.state.clone() };
        let a2 = a.clone();
        let conn = connected_fn(a, &host);
        std::thread::spawn(move || {
            match p.call(
                "session/prompt",
                json!({"sessionId": session, "prompt": prompt}),
                Duration::from_secs(24 * 3600),
                conn,
            ) {
                Ok(raw) => drv.prompt_done(&a2, raw, None),
                Err(e) => drv.prompt_done(&a2, None, Some(e)),
            }
        });
        Ok(())
    }

    fn interrupt(&self, a: &AgentRef) {
        let (session, p, ids) = {
            let mut i = a.mu.lock();
            let ids: Vec<Value> = i
                .pending
                .iter()
                .filter(|pd| gemini::is_gemini_ask(pd))
                .map(|pd| gemini::ask_id(pd))
                .collect();
            i.pending.clear();
            (i.meta.thread.clone(), i.p.clone(), ids)
        };
        let Some(p) = p else { return };
        for id in ids {
            if let Ok(raw_id) = value_to_raw(&id) {
                let _ = p.reply(&raw_id, gemini::cancelled());
            }
        }
        let _ = p.notify("session/cancel", json!({"sessionId": session}));
    }

    fn set_mode(&self, a: &AgentRef, mode: &str) {
        let (session, host, p) = {
            let i = a.mu.lock();
            (i.meta.thread.clone(), i.meta.host.clone(), i.p.clone())
        };
        let Some(p) = p else { return };
        if session.is_empty() {
            return;
        }
        let mode_id = gemini::gemini_mode(mode);
        let conn = connected_fn(a, &host);
        std::thread::spawn(move || {
            let _ = p.call(
                "session/set_mode",
                json!({"sessionId": session, "modeId": mode_id}),
                Duration::from_secs(30),
                conn,
            );
        });
    }

    fn answer(
        &self,
        a: &AgentRef,
        pd: &Arc<Pending>,
        allow: bool,
        always: bool,
        _answers: &BTreeMap<String, String>,
        _reason: &str,
    ) {
        let Some(p) = a.proc() else { return };
        let Some((id, result)) = gemini::answer(pd, allow, always) else { return };
        if let Ok(raw_id) = value_to_raw(&id) {
            let _ = p.reply(&raw_id, result);
        }
    }

    fn set_effort(&self, _a: &AgentRef, _effort: &str) {}
    fn history(&self, _a: &AgentRef) {}

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------------------------------------------------------------------------
// Small internal helpers

fn connected_fn(a: &Arc<Agent>, host: &str) -> Arc<dyn Fn() -> bool + Send + Sync> {
    let a = a.clone();
    let on = host.to_string();
    Arc::new(move || host_connected(&a, &on))
}

fn value_to_raw(v: &Value) -> anyhow::Result<Box<RawValue>> {
    Ok(RawValue::from_string(serde_json::to_string(v)?)?)
}

fn apply_claude_limits(hub: &Arc<Hub>, key: &str, m: &Value) {
    let Some((five, week)) = sb_core::usage::claude_event_windows(m) else { return };
    {
        let mut i = hub.mu.lock();
        let entry = i.limits.entry(key.to_string()).or_insert_with(Limits::default);
        if let Some(w) = five {
            if let Some(u) = w.used {
                entry.five = u;
                entry.has_five = true;
            }
            if let Some(r) = w.resets {
                entry.five_resets = GoTime(r);
            }
        }
        if let Some(w) = week {
            if let Some(u) = w.used {
                entry.week = u;
                entry.has_week = true;
            }
            if let Some(r) = w.resets {
                entry.week_resets = GoTime(r);
            }
        }
        entry.read = GoTime::now();
    }
    hub.each(|v| v.limits_changed());
}

fn apply_codex_limits(hub: &Arc<Hub>, key: &str, raw: &[u8]) {
    let Some(readings) = sb_core::usage::codex_readings(raw) else { return };
    if readings.is_empty() {
        return;
    }
    {
        let mut i = hub.mu.lock();
        let entry = i.limits.entry(key.to_string()).or_insert_with(Limits::default);
        for r in readings {
            if r.week {
                entry.week = r.used;
                entry.has_week = true;
                if let Some(t) = r.resets {
                    entry.week_resets = GoTime(t);
                }
            } else {
                entry.five = r.used;
                entry.has_five = true;
                if let Some(t) = r.resets {
                    entry.five_resets = GoTime(t);
                }
            }
        }
        entry.read = GoTime::now();
    }
    hub.each(|v| v.limits_changed());
}

fn convert_file_diffs(ds: &[sb_repo::diff::FileDiff]) -> Vec<CoreFileDiff> {
    ds.iter()
        .map(|f| CoreFileDiff {
            path: f.path.clone(),
            old_path: f.old_path.clone(),
            status: f.status,
            added: f.added as i64,
            deleted: f.deleted as i64,
            binary: f.binary,
            too_large: f.too_large,
            more: f.more as i64,
            lines: f
                .lines
                .iter()
                .map(|l| CoreDiffLine { kind: l.kind, old: l.old as i64, new: l.new as i64, text: l.text.clone() })
                .collect(),
            changed: f
                .changed
                .iter()
                .map(|l| CoreDiffLine { kind: l.kind, old: l.old as i64, new: l.new as i64, text: l.text.clone() })
                .collect(),
        })
        .collect()
}

/// Go `attach.go:imageDir`.
pub fn image_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("switchboard-images")
}

/// Go `attach.go:imageFile`.
pub fn image_file(dir: &Path, im: &Image) -> anyhow::Result<String> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let ext = match im.kind.as_str() {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        _ => "",
    };
    let p = dir.join(format!("{}{ext}", im.id));
    if !p.exists() {
        std::fs::write(&p, &im.data)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
    }
    Ok(p.to_string_lossy().into_owned())
}

fn detect_image_mime(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Go `agent.go:expandTabs`.
pub fn expand_tabs(ln: &str) -> String {
    if !ln.contains('\t') {
        return ln.to_string();
    }
    let mut b = String::new();
    let mut col = 0;
    for r in ln.chars() {
        if r == '\t' {
            let n = 8 - col % 8;
            for _ in 0..n {
                b.push(' ');
            }
            col += n;
        } else {
            b.push(r);
            col += 1;
        }
    }
    b
}

/// Go `agent.go:trimLines`.
pub fn trim_lines(s: &str, max_lines: usize, max_chars: usize) -> String {
    let trimmed = s.trim_end_matches(['\n', ' ']);
    let mut ls: Vec<String> = trimmed.split('\n').map(expand_tabs).collect();
    let mut cut = false;
    if ls.len() > max_lines {
        ls.truncate(max_lines);
        cut = true;
    }
    let mut out = ls.join("\n");
    if out.chars().count() > max_chars {
        out = out.chars().take(max_chars).collect();
        cut = true;
    }
    if cut {
        out.push_str("\n…");
    }
    out
}

/// Public helper for formatting a single-line status (re-exported for cloud tests).
pub fn one_line_text(s: &str) -> String {
    one_line(s)
}
