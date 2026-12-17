//! Port of agent.go: one coding-agent session.
//!
//! `Agent` is shared as `Arc<Agent>`. Go's `a.mu` + every field it guards live in
//! `Agent::mu: Mutex<AgentInner>`. Methods that Go calls with `a.mu` held are on
//! `AgentInner`; methods that take the lock themselves are on `Agent`.

use crate::hub::{kwv, worktree_of, Hub};
use crate::proc::Proc;
use crate::stage::join_on;
use crate::time::{clock, GoTime};
use crate::traits::{Driver, HostState};
use crate::types::*;
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use serde_json::{Map as JsonMap, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

/// Go `sessionOrigin` (tell_dispatcher.go).
pub const SESSION_ORIGIN: &str = "session:";

/// Go `readOnlyRefusal`.
pub const READ_ONLY_REFUSAL: &str = "This conversation is read-only. Switchboard refused this without asking the user. Do not try to change files or run commands; answer from what you can read.";

/// Go `reportsToDispatcher` (scripts_act.go).
pub fn reports_to_dispatcher(parent: &str) -> bool {
    parent == "dispatcher" || parent.starts_with("script:")
}

/// Go `userTurn` (work.go).
pub fn user_turn(by: &str) -> bool {
    by == "user"
}

/// Go `turnByReport` (work.go).
pub fn turn_by_report(by: &str) -> &'static str {
    match by {
        "user" => " after a message from the user",
        "dispatcher" => " after your message",
        "user and dispatcher" => " after messages from you and the user",
        "switchboard" => " after a message from Switchboard",
        "script" => " after a message from the user's script",
        "session" => " after a message from another session",
        _ => "",
    }
}

/// Go `background`.
pub fn background(subs: &[Sub]) -> Vec<Sub> {
    subs.iter().filter(|s| s.bg).cloned().collect()
}

/// Go `workCounts`.
pub fn work_counts(subs: &[Sub]) -> String {
    let mut n: HashMap<&str, usize> = HashMap::new();
    for s in subs {
        *n.entry(s.kind.as_str()).or_insert(0) += 1;
    }
    let mut parts = Vec::new();
    for k in ["agent", "command", "monitor"] {
        match n.get(k).copied().unwrap_or(0) {
            1 => parts.push(format!("1 {k}")),
            c if c > 1 => parts.push(format!("{c} {k}s")),
            _ => {}
        }
    }
    parts.join(", ")
}

/// Go `waitingOn`.
pub fn waiting_on(subs: &[Sub]) -> String {
    let c = work_counts(&background(subs));
    if !c.is_empty() {
        format!("Waiting on {c}")
    } else {
        String::new()
    }
}

/// Go `spend`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spend {
    pub known: f64,
    pub some: bool,
    pub unknowns: bool,
}

impl Spend {
    pub fn add(&mut self, snap: &Snapshot) {
        if snap.cost_unknown {
            self.unknowns = true;
            return;
        }
        self.known += snap.cost;
        self.some = true;
    }

    pub fn unknown(&self) -> bool {
        self.unknowns && !self.some
    }
}

impl fmt::Display for Spend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.unknown() {
            Ok(())
        } else if self.unknowns {
            write!(f, "${:.2}+", self.known)
        } else {
            write!(f, "${:.2}", self.known)
        }
    }
}

/// Go `shownCost`.
pub fn shown_cost(s: &Snapshot) -> String {
    if s.cost_unknown || s.cost <= 0.0 {
        return String::new();
    }
    format!("${:.2}", s.cost)
}

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

/// Go `*Agent`.
pub struct Agent {
    /// Process-unique id; use it (not `meta.id`, which can change) as a map key where
    /// Go keys maps by `*Agent`.
    pub uid: u64,
    /// Go `hub *Hub`. Weak to avoid a cycle; `None` hub = Go's `newAgent(nil, m)`.
    pub hub: Weak<Hub>,
    /// Go `drv driver`. Resolved lazily from the hub's `DriverFactory` if unset.
    pub drv: RwLock<Option<Arc<dyn Driver>>>,
    pub mu: Mutex<AgentInner>,
}

/// Everything Go's `a.mu` guards.
#[derive(Default)]
pub struct AgentInner {
    pub rewrites: HashMap<String, String>,
    pub meta: Meta,
    pub state: State,
    pub activity: String,
    pub branch: String,
    pub entries: Vec<Entry>,
    pub pending: Vec<Arc<Pending>>,
    pub cost: f64,
    pub turn_from: GoTime,
    pub err: String,

    pub finish: Option<FinishStatus>,
    /// Go `finishCancel context.CancelFunc`.
    pub finish_cancel: Option<Box<dyn FnOnce() + Send>>,
    pub finish_rev: i64,

    pub queue: Vec<Queued>,
    pub queue_id: i64,
    pub editing: i64,
    pub unread: Vec<Vec<Queued>>,
    pub turn_msgs: Vec<Queued>,

    pub extra_args: Option<Arc<dyn Fn() -> Vec<String> + Send + Sync>>,

    pub p: Option<Arc<Proc>>,
    pub proc_model: String,
    pub effort_seen: String,
    pub tool_idx: HashMap<String, usize>,

    pub cost_base: f64,
    pub proc_cost: f64,
    pub edited: BTreeMap<String, bool>,
    pub claims: Claims,
    pub cost_unknown: bool,
    pub ctx_used: i64,
    pub ctx_window: i64,
    pub replaying: bool,
    pub replay_ended: bool,
    pub last_at: GoTime,
    pub station: String,
    pub demo_asked: bool,
    pub subs: HashMap<String, Sub>,
    pub sub_order: Vec<String>,
    pub stopped: bool,
    pub stop_asked: bool,
    pub last_at_quit: String,
    pub live_replay: bool,
    pub send_after_stop: bool,
    pub replay_deny: Vec<Arc<Pending>>,
    pub asked_from: State,
    pub turn: String,
    pub marks: Vec<Mark>,
    pub note: String,
    pub cleared: i64,
    pub resetting: bool,
    pub widgets: Option<HashMap<String, usize>>,
    pub widget_uses: HashMap<String, JsonMap<String, Value>>,
    pub claimed: bool,
    pub setting_up: bool,
    pub start_note: String,
    pub conflicts: Vec<String>,
    pub idle_from: GoTime,
    pub compacting: bool,
    pub idle_compacted: bool,
    pub cloud_at: String,
    pub cloud_seen: HashSet<String>,
    pub cloud_open: Vec<CloudTool>,
    pub cloud_echo: Vec<String>,
    pub cloud_next: GoTime,
    pub cloud_tip_next: GoTime,
    pub refl: Option<Arc<Reflection>>,
    pub mem_tool: bool,
}

/// Go `Snapshot`.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub meta: Meta,
    pub state: State,
    pub activity: String,
    pub branch: String,
    pub entries: Vec<Entry>,
    pub pending: Vec<Arc<Pending>>,
    pub queued: Vec<Queued>,
    pub cost: f64,
    pub cost_unknown: bool,
    pub turn_from: GoTime,
    pub last_at: GoTime,
    pub err: String,
    pub station: String,
    pub subs: Vec<Sub>,
    pub marks: Vec<Mark>,
    pub ctx_used: i64,
    pub ctx_window: i64,
    pub cleared: i64,
    pub reported_effort: String,
    pub conflicts: Vec<String>,
    pub finish: Option<FinishStatus>,
}

/// Go `newID`: a random v4 UUID.
pub fn new_id() -> String {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).expect("random");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = |s: &[u8]| s.iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!("{}-{}-{}-{}-{}", h(&b[0..4]), h(&b[4..6]), h(&b[6..8]), h(&b[8..10]), h(&b[10..]))
}

/// Go `restoredState`.
pub fn restored_state(last: &str) -> State {
    match last {
        "interrupted" | "background" => State::Interrupted,
        "failed" => State::Failed,
        "waiting" => State::Waiting,
        "stopped" => State::Ended,
        _ => State::Done,
    }
}

impl Agent {
    /// Go `newAgent(h, m)`.
    pub fn new(hub: Weak<Hub>, m: Meta) -> Arc<Agent> {
        let mut inner = AgentInner { meta: m, state: State::Ended, ..Default::default() };
        let m = &inner.meta;
        if let Some(c) = m.cost {
            inner.cost = c;
            inner.cost_base = c;
        } else {
            inner.cost_unknown = m.launched;
        }
        if m.provider == "codex" || m.provider == "gemini" || m.cloud.is_some() {
            inner.cost_unknown = true;
        }
        inner.meta.cost = None;
        Arc::new(Agent {
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            hub,
            drv: RwLock::new(None),
            mu: Mutex::new(inner),
        })
    }

    /// A hub-less agent (Go `newAgent(nil, m)`, used by tests).
    pub fn detached(m: Meta) -> Arc<Agent> {
        Agent::new(Weak::new(), m)
    }

    pub fn hub(&self) -> Option<Arc<Hub>> {
        self.hub.upgrade()
    }

    /// The agent's driver (Go `a.drv`).
    pub fn drv(&self) -> Arc<dyn Driver> {
        if let Some(d) = self.drv.read().as_ref() {
            return d.clone();
        }
        let (provider, cloud) = {
            let i = self.mu.lock();
            (i.meta.provider.clone(), i.meta.cloud.is_some())
        };
        self.resolve_drv(&provider, cloud)
    }

    /// Resolve the driver when `self.mu` is already held (avoids re-locking `self.mu`).
    pub fn drv_locked(&self, i: &AgentInner) -> Arc<dyn Driver> {
        if let Some(d) = self.drv.read().as_ref() {
            return d.clone();
        }
        self.resolve_drv(&i.meta.provider, i.meta.cloud.is_some())
    }

    fn resolve_drv(&self, provider: &str, cloud: bool) -> Arc<dyn Driver> {
        let d = match self.hub() {
            Some(h) => h.driver_for(provider, cloud),
            None => Arc::new(NullDriver) as Arc<dyn Driver>,
        };
        *self.drv.write() = Some(d.clone());
        d
    }

    pub fn set_driver(&self, d: Arc<dyn Driver>) {
        *self.drv.write() = Some(d);
    }

    pub fn is_dispatcher(self: &Arc<Self>) -> bool {
        self.hub().is_some_and(|h| Arc::ptr_eq(&h.dispatcher, self))
    }

    pub fn meta(&self) -> Meta {
        self.mu.lock().meta.clone()
    }

    /// Go `a.skipIdleReflection` (hub.go).
    pub fn skip_idle_reflection(&self) {
        let mut i = self.mu.lock();
        if i.p.is_none() && i.refl.is_none() {
            i.meta.unreflected = false;
        }
    }

    /// Go `a.setUp` (hub.go): copy configured files and run `.switchboard.json` worktree setup.
    pub fn set_up(self: &Arc<Self>) {
        let Some(hub) = self.hub() else { return };
        let m = self.snapshot().meta;
        let mut input = sb_repo::SetupIn {
            repo: m.repo.clone(),
            top: m.worktree.clone(),
            copy: vec![".claude/settings.local.json".into()],
            command: String::new(),
        };
        let mut out = sb_repo::SetupOut::default();
        match hub.read_policy(&m.host, &m.repo) {
            Err(err) => out.err = err.to_string(),
            Ok(p) => {
                input.copy.extend(p.worktree.copy);
                input.command = p.worktree.setup;
            }
        }
        if out.err.is_empty() {
            out = if m.host.is_empty() {
                sb_repo::Direct::default().setup_worktree(&input)
            } else if let Some(host) = hub.hosts().host_for(&m.host) {
                sb_repo::transport::for_host(host).setup_worktree(&input)
            } else {
                sb_repo::SetupOut { err: format!("{}: host unreachable", m.host), ..Default::default() }
            };
        }
        let held = {
            let mut i = self.mu.lock();
            i.setting_up = false;
            i.meta.setup_ignored = out.ignored;
            if i.state == State::Starting && i.p.is_none() {
                i.state = State::Ended;
                i.activity.clear();
            }
            if !out.err.is_empty() {
                let mut text = format!("Worktree setup failed: {}.", out.err);
                let mut note = format!(
                    "[switchboard] Setting up this worktree failed: {}. It may be missing files or dependencies.",
                    out.err
                );
                if !out.tail.is_empty() {
                    text.push('\n');
                    text.push_str(&out.tail);
                    note.push_str(" The output ended with:\n");
                    note.push_str(&out.tail);
                }
                i.add_entry(Entry { kind: EntryKind::Error, text, ..Default::default() });
                if !i.note.is_empty() {
                    note = format!("{}\n\n{note}", i.note);
                }
                i.note = note;
            }
            i.meta.held
        };
        self.changed();
        hub.save();
        if !held {
            self.flush_queued();
        }
    }

    /// Go `Snapshot`.
    pub fn snapshot(&self) -> Snapshot {
        let i = self.mu.lock();
        let mut act = i.activity.clone();
        if i.refl.is_some() && i.busy() {
            act = "Reflecting".into();
        }
        Snapshot {
            meta: i.meta.clone(),
            state: i.state,
            activity: act,
            branch: i.branch.clone(),
            entries: i.entries.clone(),
            pending: i.pending.clone(),
            cost: i.cost,
            cost_unknown: i.cost_unknown,
            turn_from: i.turn_from,
            last_at: i.last_at,
            err: i.err.clone(),
            station: i.station.clone(),
            subs: i.sub_list(),
            marks: i.marks.clone(),
            ctx_used: i.ctx_used,
            ctx_window: i.ctx_window,
            cleared: i.cleared,
            queued: i.queued(),
            reported_effort: i.effort_seen.clone(),
            conflicts: i.conflicts.clone(),
            finish: i.finish.clone(),
        }
    }

    /// Go `changed`: record the phase, persist `Last`, notify views.
    pub fn changed(self: &Arc<Self>) {
        let hub = self.hub();
        let save;
        {
            let mut i = self.mu.lock();
            i.mark_phase();
            let mut s = false;
            if let Some(h) = &hub {
                if !Arc::ptr_eq(&h.dispatcher, self) && !h.quitting.load(Ordering::SeqCst) {
                    let l = i.last_state();
                    if l != i.meta.last {
                        i.meta.last = l;
                        s = true;
                    }
                }
            }
            save = s;
        }
        if let Some(h) = hub {
            h.notify(self);
            if save {
                std::thread::spawn(move || h.save());
            }
        }
    }

    /// Go `event(fn)`: run `f` under the lock, then switch to NeedsYou if prompts wait.
    pub fn event(self: &Arc<Self>, f: impl FnOnce(&mut AgentInner) -> bool) {
        let changed = {
            let mut i = self.mu.lock();
            let c = f(&mut i);
            if !i.pending.is_empty() {
                if i.state != State::NeedsYou {
                    i.asked_from = i.state;
                }
                i.state = State::NeedsYou;
                if !i.pending[0].questions.is_empty() {
                    i.activity = "Has a question".into();
                } else {
                    i.activity = format!("Wants to run {}", i.pending[0].tool).trim().to_string();
                }
            }
            c
        };
        if changed {
            self.changed();
        }
    }

    /// Go `fail`.
    pub fn fail(self: &Arc<Self>, err: &str) {
        {
            let mut i = self.mu.lock();
            i.unread.clear();
            i.state = State::Failed;
            i.err = err.to_string();
            i.add_entry(Entry { kind: EntryKind::Error, text: err.to_string(), ..Default::default() });
        }
        self.changed();
    }

    /// Go `running`.
    pub fn running(&self) -> bool {
        self.mu.lock().p.is_some()
    }

    /// Go `proc()`.
    pub fn proc(&self) -> Option<Arc<Proc>> {
        self.mu.lock().p.clone()
    }

    /// Go `Interrupt`.
    pub fn interrupt(self: &Arc<Self>) {
        if self.running() {
            self.drv().interrupt(self);
        }
    }

    /// Go `Stop`.
    pub fn stop(self: &Arc<Self>) {
        let Some(hub) = self.hub() else {
            self.halt();
            return;
        };
        let a = self.clone();
        hub.wrap_up(self, "stopped", move || a.halt(), true);
    }

    /// Go `halt`.
    pub fn halt(self: &Arc<Self>) {
        let hub = self.hub();
        let (p, idle, away) = {
            let mut i = self.mu.lock();
            let p = i.p.clone();
            i.stopped = true;
            i.stop_asked = true;
            i.meta.resume_at = GoTime::zero();
            i.meta.held = false;
            let idle = p.is_none() && i.state != State::Ended;
            if idle {
                i.state = State::Ended;
                i.activity.clear();
            }
            let mut away = None;
            if !i.meta.host_proc.is_empty() {
                if let Some(h) = &hub {
                    if h.hosts().host_state(&i.meta.host) != HostState::Connected {
                        let proc = std::mem::take(&mut i.meta.host_proc);
                        away = Some(PendingCleanup { meta: i.meta.clone(), proc, ..Default::default() });
                    }
                }
            }
            (p, idle, away)
        };
        let has_away = away.is_some();
        if let (Some(c), Some(h)) = (away, hub) {
            h.queue_cleanup(c);
        }
        if let Some(p) = p {
            p.stop();
        }
        if idle || has_away {
            self.changed();
        }
    }

    /// Go `release`.
    pub fn release(&self) {
        let p = {
            let mut i = self.mu.lock();
            i.stopped = true;
            i.p.clone()
        };
        if let Some(p) = p {
            p.close_input();
        }
    }

    /// Go `SetMode`.
    pub fn set_mode(self: &Arc<Self>, mode: &str) -> anyhow::Result<()> {
        let (on, cwd, root) = {
            let i = self.mu.lock();
            (i.meta.host.clone(), i.meta.cwd.clone(), i.meta.repo.clone())
        };
        if let Some(hub) = self.hub() {
            if !root.is_empty() {
                hub.check_policy_mode_at(&on, &root, mode)?;
            } else {
                hub.check_policy_mode(&on, &cwd, mode)?;
            }
        }
        {
            let mut i = self.mu.lock();
            if i.meta.about.is_some() && mode != "plan" {
                return Ok(());
            }
            i.meta.mode = mode.to_string();
        }
        if let Some(hub) = self.hub() {
            std::thread::spawn(move || hub.save());
        }
        if self.running() {
            self.drv().set_mode(self, mode);
        }
        self.changed();
        Ok(())
    }

    /// Go `Answer`.
    pub fn answer(
        self: &Arc<Self>,
        req_id: &str,
        allow: bool,
        always: bool,
        answers: &BTreeMap<String, String>,
    ) -> bool {
        self.resolve(req_id, allow, always, answers, "")
    }

    /// Go `Withdraw`.
    pub fn withdraw(self: &Arc<Self>, req_id: &str) -> bool {
        self.resolve(req_id, false, false, &BTreeMap::new(), crate::stale_ask::WITHDRAWN_ASK_REASON)
    }

    /// Go `resolve`.
    pub fn resolve(
        self: &Arc<Self>,
        req_id: &str,
        allow: bool,
        always: bool,
        answers: &BTreeMap<String, String>,
        reason: &str,
    ) -> bool {
        let p = {
            let mut i = self.mu.lock();
            if i.meta.cloud.is_some() {
                return false;
            }
            let Some(pos) = i.pending.iter().position(|q| q.req_id == req_id) else {
                return false;
            };
            let p = i.pending.remove(pos);
            if i.pending.is_empty() && i.state == State::NeedsYou {
                let between = i.asked_from == State::Background || i.asked_from == State::Done;
                if between {
                    i.state = State::Background;
                    i.activity.clear();
                    i.settle();
                } else {
                    i.state = State::Working;
                    i.activity = "Thinking".into();
                }
            }
            p
        };
        self.changed();
        if let Some(decide) = &p.decide {
            decide(allow);
        } else {
            self.drv().answer(self, &p, allow, always, answers, reason);
        }
        self.flush();
        if !p.questions.is_empty() {
            if let Some(hub) = self.hub() {
                withdraw_asks_about(&hub, &p);
            }
        }
        true
    }

    /// Go `Queue`.
    pub fn queue(self: &Arc<Self>, text: &str, from: &str, deny_pending: bool) -> (bool, Option<Arc<Pending>>) {
        let text = text.trim();
        self.wake_host(&self.snapshot().meta.host);
        let (held, waiting) = {
            let mut i = self.mu.lock();
            let waiting = i.blocking_prompt(deny_pending);
            let held = !text.is_empty()
                && (i.refl.is_some()
                    || (i.busy() && !i.steerable(self))
                    || i.editing != 0
                    || waiting.is_some()
                    || i.waits_for_host(self));
            if held {
                i.enqueue(text, from);
            }
            (held, waiting)
        };
        if held {
            self.changed();
        }
        (held, waiting)
    }

    /// Go `ClearQueued`.
    pub fn clear_queued(self: &Arc<Self>, id: i64) {
        {
            let mut i = self.mu.lock();
            let widget_texts: Vec<String> = i
                .queue
                .iter()
                .filter(|q| q.id == id && q.from == "widget")
                .map(|q| q.text.clone())
                .collect();
            for t in widget_texts {
                i.unanswer_widgets_inner(&t);
            }
            i.drop_queued(id);
        }
        self.changed();
        self.flush();
    }

    /// Go `BeginEdit`.
    pub fn begin_edit(self: &Arc<Self>, id: i64) -> Option<String> {
        let out = {
            let mut i = self.mu.lock();
            let found = i.queue.iter().find(|q| q.id == id && q.from != "widget").map(|q| q.text.clone());
            if found.is_some() {
                i.editing = id;
            }
            found
        };
        self.changed();
        out
    }

    /// Go `SwitchEdit`.
    pub fn switch_edit(self: &Arc<Self>, from: i64, to: i64) -> Option<String> {
        let found = {
            let mut i = self.mu.lock();
            if let Some(q) = i.queue.iter().find(|q| q.id == to && q.from != "widget") {
                let text = q.text.clone();
                i.editing = to;
                Some(text)
            } else {
                if i.editing == from {
                    i.editing = 0;
                }
                None
            }
        };
        self.changed();
        if found.is_none() {
            let a = self.clone();
            std::thread::spawn(move || a.flush());
        }
        found
    }

    /// Go `EndEdit`.
    pub fn end_edit(self: &Arc<Self>, id: i64, text: &str, save: bool) {
        let text = text.trim();
        {
            let mut i = self.mu.lock();
            if i.editing == id {
                i.editing = 0;
            }
            if save && text.is_empty() && !i.queue.iter().any(|q| q.id == id && !q.images.is_empty()) {
                i.drop_queued(id);
            }
            for q in &mut i.queue {
                if save && q.id == id {
                    q.text = text.to_string();
                }
            }
        }
        self.changed();
        self.flush();
    }

    /// Go `SendNow`.
    pub fn send_now(self: &Arc<Self>, text: &str) -> bool {
        self.send_now_images(text, Vec::new())
    }

    /// Go `SendNowImages`.
    pub fn send_now_images(self: &Arc<Self>, text: &str, imgs: Vec<Image>) -> bool {
        let text = text.trim();
        let live = {
            let mut i = self.mu.lock();
            if !text.is_empty() || !imgs.is_empty() {
                i.enqueue_with(text, "", imgs);
            }
            i.editing = 0;
            i.busy() && i.p.is_some() && !i.compacting && i.refl.is_none()
        };
        self.changed();
        if live {
            self.drv().interrupt(self);
            return true;
        }
        self.send_from("", "");
        false
    }

    /// Go `wakeHost`.
    pub fn wake_host(&self, on: &str) {
        if on.is_empty() {
            return;
        }
        if let Some(hub) = self.hub() {
            let hh = hub.hosts();
            if hh.suspended(on) {
                let on = on.to_string();
                std::thread::spawn(move || hh.wake_idle(&on));
            }
        }
    }

    /// Go `flushQueued`.
    pub fn flush_queued(self: &Arc<Self>) {
        let ready = {
            let i = self.mu.lock();
            (!i.busy() || i.steerable(self))
                && i.editing == 0
                && !i.queue.is_empty()
                && !i.waits_for_host(self)
                && !i.stop_asked
                && !i.setting_up
        };
        if ready {
            self.send_from("", "");
        }
    }

    /// Go `flush`.
    pub fn flush(self: &Arc<Self>) {
        let ready = {
            let i = self.mu.lock();
            (i.state == State::Done || i.state == State::Background || i.steerable(self))
                && i.editing == 0
                && !i.queue.is_empty()
        };
        if ready {
            self.send_from("", "");
        }
    }

    /// Go `Send`.
    pub fn send(self: &Arc<Self>, text: &str) {
        self.send_from(text, "");
    }

    /// Go `SendFrom`.
    pub fn send_from(self: &Arc<Self>, text: &str, from: &str) {
        self.deliver(text, from, Vec::new());
    }

    /// Go `SendImages`.
    pub fn send_images(self: &Arc<Self>, text: &str, imgs: Vec<Image>) {
        self.deliver(text, "", imgs);
    }

    /// Go `deliver`: queue, steer, or launch-and-send a message to the agent.
    pub fn deliver(self: &Arc<Self>, text: &str, from: &str, imgs: Vec<Image>) {
        let hub = self.hub();
        let mut text = text.trim().to_string();
        if !text.is_empty() && (from.is_empty() || from == "dispatcher") {
            if let Some(h) = &hub {
                if !Arc::ptr_eq(self, &h.dispatcher) {
                    let t = h.scripts().rewrite(self, &text, from);
                    if t != text {
                        self.mu.lock().rewrites.insert(t.clone(), text);
                        text = t;
                    }
                }
            }
        }
        if !text.is_empty() && from != "switchboard" && !text.starts_with("[switchboard]") {
            let mut i = self.mu.lock();
            if i.meta.prompt.is_empty() {
                i.meta.prompt = text.clone();
            }
        }
        let snap_meta = self.snapshot().meta;
        self.wake_host(&snap_meta.host);
        if snap_meta.cloud.is_some() {
            if !imgs.is_empty() {
                self.mu.lock().add_entry(Entry {
                    kind: EntryKind::Error,
                    text: "A cloud session takes text only; the images were not sent.".into(),
                    ..Default::default()
                });
                self.changed();
            }
            if text.is_empty() {
                return;
            }
            if let Some(h) = &hub {
                if let Err(err) = h.cloud_send(self, &text) {
                    self.mu.lock().add_entry(Entry {
                        kind: EntryKind::Error,
                        text: err.to_string(),
                        ..Default::default()
                    });
                    self.changed();
                }
            }
            return;
        }
        let has = !text.is_empty() || !imgs.is_empty();
        let goal = self.mu.lock().meta.goal.clone();
        let (capped, why) = hub
            .as_ref()
            .map(|h| h.goal_capped(&goal, &[]))
            .unwrap_or((false, String::new()));

        enum Action {
            Return,
            ChangedAndReturn,
            CappedReturn,
            Steer { send: String, send_imgs: Vec<Image>, said: Vec<Queued> },
            Start {
                msgs: Vec<Queued>,
                said: Vec<Queued>,
                joined: String,
                send_imgs: Vec<Image>,
                running: bool,
                old: Option<Arc<Proc>>,
                reflecting: bool,
                declined: Vec<Arc<Pending>>,
            },
        }

        let action = {
            let mut i = self.mu.lock();
            i.claimed = false;
            if has && i.refl.is_some() {
                i.enqueue_with(&text, from, imgs);
                Action::ChangedAndReturn
            } else {
                let stopping = i.p.is_some() && i.stop_asked;
                let steer = i.steerable(self);
                if !steer
                    && (i.busy()
                        || i.setting_up
                        || i.editing != 0
                        || (from == "dispatcher" && i.blocking_prompt(true).is_some())
                        || i.waits_for_host(self)
                        || stopping)
                {
                    if has {
                        i.enqueue_with(&text, from, imgs);
                        if stopping {
                            i.send_after_stop = true;
                        }
                        Action::ChangedAndReturn
                    } else {
                        Action::Return
                    }
                } else {
                    let refl_prompt = i.refl.as_ref().map(|r| r.prompt.load(Ordering::SeqCst));
                    let mut msgs = Vec::new();
                    let mut kept = Vec::new();
                    for q in std::mem::take(&mut i.queue) {
                        if (steer && q.from == "widget")
                            || refl_prompt.is_some_and(|pid| q.id != pid)
                        {
                            kept.push(q);
                        } else {
                            msgs.push(q);
                        }
                    }
                    if has {
                        msgs.push(Queued {
                            id: 0,
                            text: text.clone(),
                            from: from.to_string(),
                            editing: false,
                            images: imgs.clone(),
                        });
                    }
                    if msgs.is_empty() {
                        i.queue = kept;
                        Action::Return
                    } else if capped && turn_source(&msgs) == "dispatcher" {
                        i.queue = kept;
                        if has {
                            i.enqueue_with(&text, from, imgs);
                        }
                        Action::CappedReturn
                    } else {
                        i.queue = kept;
                        i.meta.held = false;
                        let mut texts = Vec::new();
                        let mut said = Vec::new();
                        let mut send_imgs = Vec::new();
                        for q in &msgs {
                            if !q.text.is_empty() {
                                texts.push(q.text.clone());
                            }
                            send_imgs.extend(q.images.clone());
                            if q.from != "widget" {
                                said.push(q.clone());
                            }
                        }
                        let joined = texts.join("\n\n");
                        if steer {
                            let send = if !i.note.is_empty() {
                                let n = std::mem::take(&mut i.note);
                                format!("{n}\n\n{joined}")
                            } else {
                                joined
                            };
                            i.note_origins(&said, &send);
                            for q in &said {
                                i.add_entry(Entry {
                                    kind: EntryKind::User,
                                    text: q.text.clone(),
                                    images: q.images.clone(),
                                    from: user_from(&q.from),
                                    ..Default::default()
                                });
                            }
                            i.unread.push(msgs);
                            Action::Steer { send, send_imgs, said }
                        } else {
                            let mut old = None;
                            if i.p.is_some()
                                && i.proc_model != i.meta.model
                                && i.state != State::NeedsYou
                                && !i.has_background()
                            {
                                old = i.p.take();
                                i.cost_base += i.proc_cost;
                                i.proc_cost = 0.0;
                            }
                            let running = i.p.is_some();
                            if !running {
                                i.stopped = false;
                                i.stop_asked = false;
                                i.proc_model = i.meta.model.clone();
                                i.effort_seen.clear();
                                i.unread.clear();
                            }
                            if self.drv_locked(&i).steers_mid_turn() {
                                i.unread.push(msgs.clone());
                            }
                            i.turn_msgs.clear();
                            i.state = State::Starting;
                            i.meta.turn_by = turn_source(&msgs).into();
                            i.meta.unreflected = !i.meta.operator.is_empty();
                            let reflecting = i.refl.is_some();
                            let declined = std::mem::take(&mut i.pending);
                            for q in &said {
                                i.add_entry(Entry {
                                    kind: EntryKind::User,
                                    text: q.text.clone(),
                                    images: q.images.clone(),
                                    from: user_from(&q.from),
                                    ..Default::default()
                                });
                            }
                            i.activity = "Starting".into();
                            i.turn_from = GoTime::now();
                            i.err.clear();
                            i.meta.resume_at = GoTime::zero();
                            Action::Start {
                                msgs,
                                said,
                                joined,
                                send_imgs,
                                running,
                                old,
                                reflecting,
                                declined,
                            }
                        }
                    }
                }
            }
        };

        match action {
            Action::Return => return,
            Action::ChangedAndReturn => {
                self.changed();
                return;
            }
            Action::CappedReturn => {
                self.changed();
                if let Some(h) = hub {
                    let a = self.clone();
                    std::thread::spawn(move || h.report(&a, &format!("did not start your message because {why}")));
                }
                return;
            }
            Action::Steer { send, send_imgs, said } => {
                self.changed();
                self.checkpoint(&said);
                if let Err(err) = self.drv().send(self, &send, &send_imgs) {
                    self.fail(&err.to_string());
                }
                return;
            }
            Action::Start {
                msgs,
                said,
                joined,
                send_imgs,
                running,
                old,
                reflecting,
                declined,
            } => {
                let tools_moved = if !running {
                    hub.as_ref().and_then(|h| h.mcp()).is_some_and(|m| m.note_tool_changes(self))
                } else {
                    false
                };
                let send = {
                    let mut i = self.mu.lock();
                    let s = if !i.note.is_empty() {
                        let n = std::mem::take(&mut i.note);
                        format!("{n}\n\n{joined}")
                    } else {
                        joined
                    };
                    i.note_origins(&said, &s);
                    s
                };
                if tools_moved {
                    if let Some(h) = hub.clone() {
                        std::thread::spawn(move || h.save());
                    }
                }
                if !reflecting {
                    if let Some(h) = &hub {
                        h.reopen_goal(&goal);
                    }
                }
                if let Some(old) = old {
                    old.stop();
                }
                self.changed();
                self.checkpoint(&said);
                if !running {
                    if let Some(h) = &hub {
                        if Arc::ptr_eq(self, &h.dispatcher) {
                            if let Some(m) = h.mcp() {
                                if let Err(err) = m.pick_dispatcher() {
                                    self.fail(&err.to_string());
                                    return;
                                }
                            }
                        }
                    }
                    let p = match self.drv().launch(self) {
                        Ok(p) => p,
                        Err(err) => {
                            self.fail(&err.to_string());
                            return;
                        }
                    };
                    let save_launched = {
                        let mut i = self.mu.lock();
                        i.p = Some(p);
                        if !i.meta.launched {
                            i.meta.launched = true;
                            true
                        } else {
                            false
                        }
                    };
                    if save_launched {
                        if let Some(h) = hub.clone() {
                            std::thread::spawn(move || h.save());
                        }
                    }
                }
                if !declined.is_empty() {
                    let reason = decline_reason(&msgs);
                    let empty_answers = BTreeMap::new();
                    for p in &declined {
                        if let Some(decide) = &p.decide {
                            decide(false);
                        } else {
                            self.drv().answer(self, p, false, false, &empty_answers, &reason);
                        }
                    }
                }
                {
                    let mut i = self.mu.lock();
                    i.state = State::Working;
                    i.activity = "Thinking".into();
                    i.station = "Think".into();
                }
                self.changed();
                if let Err(err) = self.drv().send(self, &send, &send_imgs) {
                    self.fail(&err.to_string());
                    return;
                }
                self.flush();
            }
        }
    }

    /// Go `checkpoint`.
    pub fn checkpoint(self: &Arc<Self>, said: &[Queued]) {
        let Some(hub) = self.hub() else { return };
        if Arc::ptr_eq(self, &hub.dispatcher) || said.is_empty() {
            return;
        }
        let m = self.meta();
        let changes = hub.changes();
        let seq = changes.checkout_bump(&m);
        let cp = self.take_checkpoint();
        if let Some(seq) = seq {
            changes.checkout_settle(&m, seq, &cp);
        }
        let first = {
            let mut i = self.mu.lock();
            let first = sb_repo::first_checkpoint(&i.meta.checkpoints).is_empty();
            for _ in said {
                i.meta.checkpoints.push(cp.clone());
            }
            first
        };
        let hub2 = hub.clone();
        std::thread::spawn(move || hub2.save());
        if first && !cp.is_empty() {
            changes.refresh_changes(self);
        }
    }

    /// Go `takeCheckpoint`.
    pub fn take_checkpoint(self: &Arc<Self>) -> String {
        let Some(hub) = self.hub() else { return String::new() };
        let m = self.meta();
        if Arc::ptr_eq(self, &hub.dispatcher) || m.repo.is_empty() {
            return String::new();
        }
        let r = sb_repo::checkpoint_ref(&m.id, m.checkpoints.len());
        let res = if m.host.is_empty() {
            sb_repo::Direct::default().checkpoint(&m.cwd, &r)
        } else if let Some(host) = hub.hosts().host_for(&m.host) {
            sb_repo::transport::for_host(host).checkpoint(&m.cwd, &r)
        } else {
            Err(anyhow::anyhow!("{}: host unreachable", m.host))
        };
        match res {
            Ok(sha) => sha,
            Err(err) => {
                eprintln!("checkpoint {}: {err}", m.title);
                String::new()
            }
        }
    }

    /// Go `Restore`.
    pub fn restore(self: &Arc<Self>, n: usize, before: &str) -> anyhow::Result<()> {
        let (m, st) = {
            let i = self.mu.lock();
            (i.meta.clone(), i.state)
        };
        if matches!(st, State::Working | State::Starting | State::NeedsYou) {
            anyhow::bail!("wait for the turn to finish, or interrupt it, before restoring files");
        }
        let Some(sha) = m.checkpoints.get(n).filter(|s| !s.is_empty()) else {
            anyhow::bail!("there is no checkpoint for that message");
        };
        let hub = self.hub();
        if m.host.is_empty() {
            sb_repo::Direct::default().restore(&m.cwd, sha)?;
        } else if let Some(host) = hub.as_ref().and_then(|h| h.hosts().host_for(&m.host)) {
            sb_repo::transport::for_host(host).restore(&m.cwd, sha)?;
        } else {
            anyhow::bail!("{}: host unreachable", m.host);
        }
        {
            let mut i = self.mu.lock();
            let line = one_line(before);
            i.note = format!(
                "[switchboard] The user restored the files in this folder to how they were just before their message \"{line}\". Every change made after that point, by you or anyone else, is gone. Check the files again before relying on what you did since."
            );
            i.add_entry(Entry {
                kind: EntryKind::Note,
                text: format!("Files restored to before “{line}”"),
                ..Default::default()
            });
        }
        self.changed();
        if let Some(h) = hub {
            h.changes().refresh_changes(self);
        }
        Ok(())
    }

    /// Go `screenAsk`.
    pub fn screen_ask(self: &Arc<Self>, p: Arc<Pending>) {
        let Some(hub) = self.hub() else { return };
        let why = hub.scripts().screen_ask(self, &p);
        if !why.is_empty() {
            self.mu.lock().add_entry(Entry {
                kind: EntryKind::Note,
                text: format!("Your script denied {}: {why}", prompt_line(&p)),
                ..Default::default()
            });
            self.changed();
            self.drv().answer(
                self,
                &p,
                false,
                false,
                &BTreeMap::new(),
                &format!("The user's script denied this: {why}"),
            );
            return;
        }
        let a = self.clone();
        self.event(move |i| {
            i.ask(&a, p);
            true
        });
    }

    /// Go `refreshBranch`.
    pub fn refresh_branch(self: &Arc<Self>) {
        let Some(hub) = self.hub() else { return };
        let (need_repo, on, cwd) = {
            let i = self.mu.lock();
            (i.meta.repo.is_empty(), i.meta.host.clone(), i.meta.cwd.clone())
        };
        if need_repo {
            let root = hub.repo_root(&on, &cwd);
            if !root.is_empty() {
                self.mu.lock().meta.repo = root;
            }
        }
        let branch = if on.is_empty() {
            sb_repo::Direct::default().branch(&cwd)
        } else if let Some(host) = hub.hosts().host_for(&on) {
            sb_repo::transport::for_host(host).branch(&cwd)
        } else {
            return;
        };
        let Ok(b) = branch else { return };
        let meta = self.meta();
        let wt = worktree_of(&meta);
        let conflicts = if meta.host.is_empty() {
            sb_repo::Direct::default().conflicts(&wt).unwrap_or_default()
        } else if let Some(host) = hub.hosts().host_for(&meta.host) {
            sb_repo::transport::for_host(host).conflicts(&wt).unwrap_or_default()
        } else {
            Vec::new()
        };
        let changed = {
            let mut i = self.mu.lock();
            let same = i.branch == b && i.conflicts == conflicts;
            i.branch = b;
            i.conflicts = conflicts;
            !same
        };
        if changed {
            self.changed();
        }
    }

    /// Go `exited(p, err)`: the process ended.
    pub fn exited(self: &Arc<Self>, p: &Arc<Proc>, err: Option<String>) {
        let hub = self.hub();
        let waiting;
        {
            let mut i = self.mu.lock();
            if !i.p.as_ref().is_some_and(|x| Arc::ptr_eq(x, p)) {
                return;
            }
            let between = i.state == State::Done && i.pending.is_empty();
            let background = i.state == State::Background;
            i.p = None;
            i.unread.clear();
            i.turn_msgs.clear();
            i.meta.host_proc.clear();
            i.compacting = false;
            i.effort_seen.clear();
            i.station.clear();
            i.turn.clear();
            i.subs.clear();
            i.sub_order.clear();
            i.cost_base += i.proc_cost;
            i.proc_cost = 0.0;
            i.pending.clear();
            i.activity.clear();
            let label = hub
                .as_ref()
                .map(|h| h.hosts().host_label(&i.meta.host))
                .unwrap_or_else(|| if i.meta.host.is_empty() { HERE.into() } else { i.meta.host.clone() });
            let reaped = p.reaped.load(Ordering::SeqCst);
            let lost = p.lost.load(Ordering::SeqCst);
            if reaped && !i.stopped {
                let mut what = "between turns";
                if between {
                    i.state = State::Done;
                } else {
                    i.state = State::Interrupted;
                    what = "in the middle of its turn";
                    if i.meta.last != "background" {
                        i.meta.last = "interrupted".into();
                    }
                }
                i.add_entry(Entry {
                    kind: EntryKind::Note,
                    text: format!("The helper on {label} ended the agent {what} after it was quiet for its limit while Switchboard was away. A message resumes it."),
                    ..Default::default()
                });
                if i.state == State::Interrupted {
                    if let Some(h) = &hub {
                        h.note_interrupted(self);
                    }
                }
            } else if lost && !i.stopped && between {
                i.state = State::Done;
            } else if lost && !i.stopped {
                i.state = State::Interrupted;
                let mut what = "this turn";
                if background {
                    i.meta.last = "background".into();
                    what = "its background work";
                } else if i.meta.last != "background" {
                    i.meta.last = "interrupted".into();
                }
                i.add_entry(Entry {
                    kind: EntryKind::Note,
                    text: format!("The connection to {label} dropped, which ended {what}"),
                    ..Default::default()
                });
                if let Some(h) = &hub {
                    h.note_interrupted(self);
                }
            } else if let (Some(e), false) = (err, i.stopped) {
                i.state = State::Failed;
                i.err = p.stderr().trim().to_string();
                if i.err.is_empty() {
                    i.err = e;
                }
                let text = format!("{} exited: {}", provider_name(&i.meta.provider), i.err);
                i.add_entry(Entry { kind: EntryKind::Error, text, ..Default::default() });
            } else {
                i.state = State::Ended;
            }
            waiting = !i.queue.is_empty() && i.send_after_stop;
            i.send_after_stop = false;
            if waiting {
                i.stop_asked = false;
            }
        }
        self.changed();
        if waiting {
            let a = self.clone();
            std::thread::spawn(move || a.flush_queued());
        }
    }
}

/// Go `providerName` (providers.go) for messages; core-B owns the full table.
pub fn provider_name(p: &str) -> &'static str {
    match p {
        "codex" => "Codex",
        "gemini" => "Gemini",
        _ => "Claude",
    }
}

/// Go `promptLine` (mcp.go).
pub fn prompt_line(p: &Pending) -> String {
    if p.summary.is_empty() {
        p.tool.clone()
    } else {
        format!("{}: {}", p.tool, p.summary)
    }
}

/// Go `declineReason`.
pub fn decline_reason(msgs: &[Queued]) -> String {
    let mut user = Vec::new();
    let mut disp = Vec::new();
    for q in msgs {
        if q.text.is_empty() {
            continue;
        }
        if q.from == "dispatcher" {
            disp.push(q.text.as_str());
        } else {
            user.push(q.text.as_str());
        }
    }
    let mut b = String::new();
    if !user.is_empty() {
        b.push_str("The user declined this. To tell you how to proceed, the user said:\n");
        b.push_str(&user.join("\n\n"));
    } else {
        b.push_str("Switchboard's dispatcher, an agent and not the user, declined this.");
    }
    if !disp.is_empty() {
        b.push_str("\n\nTo tell you how to proceed, the dispatcher said:\n");
        b.push_str(&disp.join("\n\n"));
    }
    b
}

/// Go `linkDispatcherAsk` (stale_ask.go).
fn link_dispatcher_ask(hub: &Arc<Hub>, p: &Arc<Pending>) {
    let mut matched = Vec::new();
    for a in hub.agents() {
        let s = a.snapshot();
        for q in &s.pending {
            if !q.questions.is_empty() && crate::stale_ask::asks_about(&p.questions, &s.meta.title, &q.questions) {
                matched.push(q.clone());
            }
        }
    }
    if !matched.is_empty() {
        p.concerns.lock().extend(matched);
    }
}

/// Go `withdrawAsksAbout` (stale_ask.go).
fn withdraw_asks_about(hub: &Arc<Hub>, answered: &Arc<Pending>) {
    let d = hub.dispatcher.clone();
    let ids: Vec<String> = {
        let i = d.mu.lock();
        i.pending
            .iter()
            .filter(|q| q.concerns.lock().iter().any(|c| Arc::ptr_eq(c, answered)))
            .map(|q| q.req_id.clone())
            .collect()
    };
    for id in ids {
        d.withdraw(&id);
    }
}

impl AgentInner {
    pub fn busy(&self) -> bool {
        self.state.busy()
    }

    /// Go `lastState`.
    pub fn last_state(&self) -> String {
        if self.stop_asked {
            return "stopped".into();
        }
        match self.state {
            State::Working | State::Starting => return "interrupted".into(),
            State::Interrupted => {
                return if self.meta.last == "background" { "background".into() } else { "interrupted".into() }
            }
            State::Background => return "background".into(),
            State::NeedsYou | State::Done => return "ready".into(),
            State::Failed => return "failed".into(),
            State::Waiting => return "waiting".into(),
            State::Ended => {
                if self.stopped {
                    return "stopped".into();
                }
            }
        }
        self.meta.last.clone()
    }

    /// Go `markPhase`.
    pub fn mark_phase(&mut self) {
        let ph = match self.state {
            State::NeedsYou => "You".to_string(),
            State::Working | State::Starting => {
                if self.station.is_empty() {
                    "Think".into()
                } else {
                    self.station.clone()
                }
            }
            _ => String::new(),
        };
        if self.marks.last().is_some_and(|m| m.phase == ph) {
            return;
        }
        if self.marks.is_empty() && ph.is_empty() {
            return;
        }
        self.marks.push(Mark { at: GoTime::now(), phase: ph });
        if self.marks.len() > 400 {
            let cut = self.marks.len() - 300;
            self.marks.drain(..cut);
        }
    }

    /// Go `savedMeta`.
    pub fn saved_meta(&self) -> Meta {
        let mut m = self.meta.clone();
        if !self.cost_unknown {
            m.cost = Some(self.cost);
        }
        m
    }

    /// Go `queued`.
    pub fn queued(&self) -> Vec<Queued> {
        self.queue.iter().map(|q| Queued { editing: q.id == self.editing, ..q.clone() }).collect()
    }

    /// Go `subList`.
    pub fn sub_list(&self) -> Vec<Sub> {
        self.sub_order.iter().filter_map(|id| self.subs.get(id).cloned()).collect()
    }

    /// Go `hasBackground`.
    pub fn has_background(&self) -> bool {
        self.subs.values().any(|s| s.bg)
    }

    /// Go `settle`.
    pub fn settle(&mut self) {
        if self.state == State::Background && !self.has_background() {
            self.state = State::Done;
        }
    }

    /// Go `dropSub`.
    pub fn drop_sub(&mut self, a: &Arc<Agent>, id: &str) {
        if let Some(s) = self.subs.remove(id) {
            if let Some(h) = a.hub() {
                let mut extra = JsonMap::new();
                extra.insert("kind".into(), kwv(&s.kind));
                extra.insert("desc".into(), Value::String(s.desc));
                h.scripts().event("sub-finished", Some(a), Some(extra));
            }
        }
        self.sub_order.retain(|x| x != id);
    }

    /// Go `clearSubs`.
    pub fn clear_subs(&mut self) {
        self.subs.retain(|_, s| s.bg);
        let subs = &self.subs;
        self.sub_order.retain(|id| subs.contains_key(id));
    }

    /// Go `clearConversation`.
    pub fn clear_conversation(&mut self) {
        self.entries.clear();
        self.tool_idx.clear();
        self.widgets = None;
        self.cleared += 1;
        self.resetting = true;
    }

    /// Go `adoptSession`.
    pub fn adopt_session(&mut self, a: &Arc<Agent>, id: &str) {
        if !self.resetting || id.is_empty() {
            return;
        }
        self.resetting = false;
        if id != self.meta.id {
            self.meta.id = id.to_string();
            if let Some(h) = a.hub() {
                std::thread::spawn(move || h.save());
            }
        }
    }

    /// Go `addEntry`.
    pub fn add_entry(&mut self, mut e: Entry) -> usize {
        if !self.replaying {
            self.last_at = clock::now();
            e.at = self.last_at;
        }
        if e.kind == EntryKind::User && e.from.is_empty() {
            e.from = message_origin(&self.meta, &e.text);
        }
        self.entries.push(e);
        self.entries.len() - 1
    }

    /// Go `noteOrigins`.
    pub fn note_origins(&mut self, said: &[Queued], send: &str) {
        if said.is_empty() {
            return;
        }
        let mut bare = self.meta.clone();
        bare.origins.clear();
        let mut add: BTreeMap<String, String> = BTreeMap::new();
        let mut keep = |text: &str, from: &str| {
            let derived = message_origin(&bare, text);
            let derived = if derived.is_empty() { "user" } else { derived.as_str() };
            if derived != from {
                add.insert(text.to_string(), from.to_string());
            }
        };
        let mut from = user_from(&said[0].from);
        for q in said {
            let qf = user_from(&q.from);
            if qf != from {
                from = "user".into();
            }
            keep(&q.text, &qf);
        }
        if said.len() > 1 || send != said[0].text {
            keep(send, &from);
        }
        if add.is_empty() {
            return;
        }
        self.meta.origins.extend(add);
    }

    /// Go `enqueueWith`.
    pub fn enqueue_with(&mut self, text: &str, from: &str, imgs: Vec<Image>) {
        self.queue_id += 1;
        self.queue.push(Queued {
            id: self.queue_id,
            text: text.into(),
            from: from.into(),
            images: imgs,
            editing: false,
        });
    }

    /// Go `enqueue`.
    pub fn enqueue(&mut self, text: &str, from: &str) {
        self.enqueue_with(text, from, Vec::new());
    }

    /// Go `dropQueued`.
    pub fn drop_queued(&mut self, id: i64) {
        if let Some(i) = self.queue.iter().position(|q| q.id == id) {
            self.queue.remove(i);
        }
        if self.editing == id {
            self.editing = 0;
        }
    }

    fn unanswer_widgets_inner(&mut self, text: &str) {
        let (replies, _) = sb_widget::replies(text);
        let Some(widgets) = &self.widgets else { return };
        for r in replies {
            if let Some(&idx) = widgets.get(&r.id) {
                if let Some(e) = self.entries.get_mut(idx) {
                    e.answer = None;
                }
            }
        }
    }

    /// Go `blockingPrompt`.
    pub fn blocking_prompt(&self, deny_pending: bool) -> Option<Arc<Pending>> {
        let mut hold = None;
        for p in &self.pending {
            if !p.questions.is_empty() {
                return Some(p.clone());
            }
            if !deny_pending && hold.is_none() {
                hold = Some(p.clone());
            }
        }
        hold
    }

    /// Go `consumed`.
    pub fn consumed(&mut self) -> bool {
        if self.unread.is_empty() {
            return false;
        }
        let first = self.unread.remove(0);
        self.turn_msgs.extend(first);
        let by = turn_source(&self.turn_msgs);
        if by.is_empty() || by == self.meta.turn_by {
            return false;
        }
        self.meta.turn_by = by.into();
        true
    }

    /// Go `steerable`. `a` is the agent this inner belongs to (for the driver check).
    pub fn steerable(&self, a: &Arc<Agent>) -> bool {
        self.state == State::Working
            && self.p.is_some()
            && !self.compacting
            && self.pending.is_empty()
            && self.editing == 0
            && !self.stop_asked
            && a.drv_locked(self).steers_mid_turn()
            && !self.waits_for_host(a)
    }

    /// Go `waitsForHost`.
    pub fn waits_for_host(&self, a: &Arc<Agent>) -> bool {
        if self.meta.host.is_empty() || self.meta.cloud.is_some() {
            return false;
        }
        if self.p.is_none() && !self.meta.host_proc.is_empty() {
            return true;
        }
        a.hub().map_or(false, |h| h.hosts().host_state(&self.meta.host) != HostState::Connected)
    }

    /// Go `live`.
    pub fn live(&mut self) {
        if self.state == State::Starting {
            self.state = State::Working;
        }
    }

    /// Go `say`.
    pub fn say(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        self.add_entry(Entry { kind: EntryKind::Assistant, text: text.into(), ..Default::default() });
        self.activity = "Writing".into();
        self.live();
    }

    /// Go `think`.
    pub fn think(&mut self) {
        self.activity = "Thinking".into();
        if !self.replaying {
            self.station = "Think".into();
        }
        self.live();
    }

    /// Go `toolStart`.
    pub fn tool_start(&mut self, a: &Arc<Agent>, id: &str, name: &str, summary: &str, station: &str) {
        let mut e = Entry {
            id: id.into(),
            kind: EntryKind::Tool,
            tool: name.into(),
            text: summary.into(),
            ..Default::default()
        };
        if !self.replaying {
            e.start = GoTime::now();
        }
        let idx = self.add_entry(e);
        self.tool_idx.insert(id.to_string(), idx);
        self.activity = format!("{name} {summary}").trim().to_string();
        if station == "Run" || station == "Test" {
            if let Some(h) = a.hub() {
                h.changes().shell_start(a, id, summary);
            }
        }
        if !self.replaying {
            self.station = station.into();
        }
        self.live();
    }

    /// Go `toolEnd`.
    pub fn tool_end(&mut self, a: &Arc<Agent>, id: &str, detail: &str, failed: bool) -> bool {
        let Some(&idx) = self.tool_idx.get(id) else {
            return false;
        };
        if let Some(e) = self.entries.get_mut(idx) {
            e.detail = trim_lines(detail, 12, 1200);
            e.failed = failed;
            if !e.start.is_zero() {
                e.end = GoTime::now();
            }
            e.rev += 1;
        }
        if self.state == State::Working {
            self.activity = "Thinking".into();
        }
        if !self.replaying {
            if let Some(h) = a.hub() {
                h.changes().shell_end(a, id);
                h.changes().changes_soon(a);
            }
        }
        true
    }

    /// Go `claim`.
    pub fn claim(&mut self, d: &[FileDiff]) {
        for f in d {
            let p = join_on(&self.meta.host, &self.meta.cwd, &f.path);
            self.claims.add(&p, 0, "");
            for l in &f.changed {
                self.claims.add(&p, l.kind, &l.text);
            }
        }
    }

    /// Go `setDiff`.
    pub fn set_diff(&mut self, a: &Arc<Agent>, id: &str, d: Vec<FileDiff>) {
        let Some(&idx) = self.tool_idx.get(id) else { return };
        if d.is_empty() {
            return;
        }
        self.claim(&d);
        if !self.replaying {
            for f in &d {
                self.edited.insert(f.path.clone(), true);
            }
            if let Some(h) = a.hub() {
                h.changes().changes_soon(a);
            }
        }
        if let Some(e) = self.entries.get_mut(idx) {
            e.diff = d;
        }
    }

    /// Go `ask`.
    pub fn ask(&mut self, a: &Arc<Agent>, p: Arc<Pending>) {
        if self.meta.about.is_some() && p.questions.is_empty() {
            if self.replaying {
                self.replay_deny.push(p);
                return;
            }
            let a2 = a.clone();
            std::thread::spawn(move || {
                a2.drv().answer(&a2, &p, false, false, &BTreeMap::new(), READ_ONLY_REFUSAL);
            });
            return;
        }
        let hub = a.hub();
        if p.questions.is_empty() && !self.replaying && !p.screened.load(Ordering::SeqCst) {
            if let Some(h) = &hub {
                if !Arc::ptr_eq(a, &h.dispatcher) && h.scripts().has("before", "permission-request") {
                    p.screened.store(true, Ordering::SeqCst);
                    let a2 = a.clone();
                    std::thread::spawn(move || a2.screen_ask(p));
                    return;
                }
            }
        }
        self.pending.push(p.clone());
        if !self.replaying {
            if let Some(h) = hub {
                let (h2, a2) = (h.clone(), a.clone());
                std::thread::spawn(move || h2.alert(&a2));
                if Arc::ptr_eq(a, &h.dispatcher) && !p.questions.is_empty() {
                    std::thread::spawn(move || link_dispatcher_ask(&h, &p));
                }
            }
        }
    }

    /// Go `turnEnd`.
    pub fn turn_end(&mut self, a: &Arc<Agent>, err_text: &str) {
        if !err_text.is_empty() {
            self.add_entry(Entry { kind: EntryKind::Error, text: err_text.into(), ..Default::default() });
        }
        let hub = a.hub();
        if let Some(h) = &hub {
            h.changes().shell_drop(a);
        }
        let compacted = self.compacting;
        self.compacting = false;
        if !compacted {
            self.idle_from = clock::now();
            self.idle_compacted = false;
        }
        self.state = State::Done;
        self.activity.clear();
        self.pending.clear();
        self.station.clear();
        self.turn.clear();
        self.turn_msgs.clear();
        self.clear_subs();
        if self.has_background() {
            self.state = State::Background;
        }
        if self.replaying {
            self.replay_ended = true;
            return;
        }
        {
            let a2 = a.clone();
            std::thread::spawn(move || a2.refresh_branch());
        }
        if !self.edited.is_empty() {
            let paths: Vec<String> = std::mem::take(&mut self.edited).into_keys().collect();
            if let Some(h) = &hub {
                let (ch, a2) = (h.changes(), a.clone());
                std::thread::spawn(move || ch.note_edits(&a2, paths));
            }
        }
        if !self.unread.is_empty() {
            self.state = State::Working;
            self.activity = "Thinking".into();
            self.station = "Think".into();
            self.turn_from = GoTime::now();
            let all_unread: Vec<Queued> = self.unread.iter().flatten().cloned().collect();
            self.meta.turn_by = turn_source(&all_unread).into();
            if self.editing == 0 && !self.queue.is_empty() {
                let a2 = a.clone();
                std::thread::spawn(move || a2.flush());
            }
            return;
        }
        if self.editing == 0 && !self.queue.is_empty() {
            let a2 = a.clone();
            std::thread::spawn(move || a2.flush());
            return;
        }
        if compacted {
            if let Some(h) = hub {
                std::thread::spawn(move || h.flush_reports());
            }
            return;
        }
        if self.state == State::Background {
            if user_turn(&self.meta.turn_by) {
                return;
            }
            if let Some(h) = hub {
                let a2 = a.clone();
                let msg = format!(
                    "finished its turn{}, {}",
                    turn_by_report(&self.meta.turn_by),
                    waiting_on(&self.sub_list()).to_lowercase()
                );
                std::thread::spawn(move || h.report(&a2, &msg));
            }
            return;
        }
        self.meta.finished = clock::now();
        if let Some(h) = hub {
            let h_save = h.clone();
            std::thread::spawn(move || h_save.save());
            let a2 = a.clone();
            std::thread::spawn(move || h.done(&a2));
        }
    }

    /// Go `wake`.
    pub fn wake(&mut self) {
        if self.state != State::Done && self.state != State::Background {
            return;
        }
        self.state = State::Working;
        self.activity = "Thinking".into();
        self.turn_from = GoTime::now();
        self.meta.turn_by = "background".into();
        self.turn_msgs.clear();
    }
}

/// Go `turnSource`.
pub fn turn_source(msgs: &[Queued]) -> &'static str {
    let (mut user, mut disp, mut sb, mut scr, mut ses) = (false, false, false, false, false);
    for q in msgs {
        if q.from == "dispatcher" {
            disp = true;
        } else if q.from == "switchboard" {
            sb = true;
        } else if q.from.starts_with("script:") {
            scr = true;
        } else if q.from.starts_with(SESSION_ORIGIN) {
            ses = true;
        } else {
            user = true;
        }
    }
    if user && disp {
        "user and dispatcher"
    } else if scr {
        "script"
    } else if user {
        "user"
    } else if disp {
        "dispatcher"
    } else if ses {
        "session"
    } else if sb {
        "switchboard"
    } else {
        ""
    }
}

/// Go `userFrom`.
pub fn user_from(from: &str) -> String {
    if from == "dispatcher" || from == "switchboard" || from.starts_with("script:") || from.starts_with(SESSION_ORIGIN) {
        from.to_string()
    } else {
        "user".into()
    }
}

/// Go `messageOrigin`.
pub fn message_origin(m: &Meta, text: &str) -> String {
    if let Some(o) = m.origins.get(text) {
        if !o.is_empty() {
            return o.clone();
        }
    }
    if text.starts_with("[switchboard]") {
        return "switchboard".into();
    }
    if reports_to_dispatcher(&m.parent) && !m.brief.is_empty() && text == m.brief {
        return m.parent.clone();
    }
    String::new()
}

/// Go `commandStation`.
pub fn command_station(cmd: &str) -> &'static str {
    static TEST_CMD: OnceLock<Regex> = OnceLock::new();
    let re = TEST_CMD.get_or_init(|| {
        Regex::new(r"(?i)\b(test|tests|pytest|jest|vitest|mocha|rspec|spec|go vet|lint|eslint|tsc|mypy|cargo check|cargo clippy|make check|ruff|golangci)\b").unwrap()
    });
    if re.is_match(cmd) {
        "Test"
    } else {
        "Run"
    }
}

/// Go `shortPath`.
pub fn short_path(p: &str) -> String {
    let mut s = p.to_string();
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() && s.starts_with(&home) {
            s = format!("~{}", &s[home.len()..]);
        }
    }
    let sep = std::path::MAIN_SEPARATOR;
    let parts: Vec<&str> = s.split(sep).collect();
    if parts.len() > 4 {
        let tail = parts[parts.len() - 3..].join(&sep.to_string());
        return format!("…{sep}{tail}");
    }
    s
}

/// Go `oneLine`.
pub fn one_line(s: &str) -> String {
    let mut s = s.trim().to_string();
    if let Some(i) = s.find('\n') {
        s.truncate(i);
        s.push_str(" …");
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > 160 {
        let prefix: String = chars[..160].iter().collect();
        return format!("{prefix}…");
    }
    s
}

/// Go `expandTabs`.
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
            continue;
        }
        b.push(r);
        col += 1;
    }
    b
}

/// Go `trimLines`.
pub fn trim_lines(s: &str, lines: usize, chars: usize) -> String {
    let trimmed = s.trim_end_matches(['\n', ' ']);
    let mut ls: Vec<String> = trimmed.split('\n').map(expand_tabs).collect();
    let mut cut = false;
    if ls.len() > lines {
        ls.truncate(lines);
        cut = true;
    }
    let mut out = ls.join("\n");
    let runes: Vec<char> = out.chars().collect();
    if runes.len() > chars {
        out = runes[..chars].iter().collect();
        cut = true;
    }
    if cut {
        out.push_str("\n…");
    }
    out
}

/// A driver that does nothing (hub-less agents, tests before sb-drivers is installed).
pub struct NullDriver;
impl Driver for NullDriver {
    fn launch(&self, _a: &Arc<Agent>) -> anyhow::Result<Arc<Proc>> {
        anyhow::bail!("no driver installed")
    }
    fn send(&self, _a: &Arc<Agent>, _t: &str, _i: &[Image]) -> anyhow::Result<()> {
        anyhow::bail!("no driver installed")
    }
    fn interrupt(&self, _a: &Arc<Agent>) {}
    fn answer(&self, _a: &Arc<Agent>, _p: &Arc<Pending>, _al: bool, _alw: bool, _an: &BTreeMap<String, String>, _r: &str) {}
    fn set_mode(&self, _a: &Arc<Agent>, _m: &str) {}
    fn set_effort(&self, _a: &Arc<Agent>, _e: &str) {}
    fn history(&self, _a: &Arc<Agent>) {}
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
