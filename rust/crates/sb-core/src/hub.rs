//! Port of hub.go: the hub owning every session, settings and state.json.
//!
//! `Hub` is shared as `Arc<Hub>`. Go's `h.mu` and the fields it guards are
//! `Hub::mu: Mutex<HubInner>`; Go's other mutexes and atomics are separate fields.
//! Go maps keyed by `*Agent` are keyed by `Agent::uid`.

use crate::agent::{
    new_id, one_line, reports_to_dispatcher, restored_state, short_path, turn_by_report, user_turn,
    Agent,
};
use crate::signal::Timer;
use crate::state;
use crate::time::GoTime;
use crate::traits::*;
use crate::types::*;
use parking_lot::{Mutex, RwLock};
use serde_json::{Map as JsonMap, Value};
use std::any::Any;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum HubError {
    /// Go `errQuitting`.
    #[error("Switchboard is quitting")]
    Quitting,
}

/// Go `quitGrace`.
pub const QUIT_GRACE: Duration = Duration::from_secs(2);

/// Go `reportWindow`: wait a moment so a burst from a swarm reaches the dispatcher as one turn.
pub const REPORT_WINDOW: Duration = Duration::from_secs(3);

/// Go `reportGap`: minimum spacing between dispatcher report turns.
pub const REPORT_GAP: Duration = Duration::from_secs(30);

/// Go `resumeNote`.
pub const RESUME_NOTE: &str = "[switchboard] Switchboard restarted while you were in the middle of a turn, so that turn stopped. Check where things stand and carry on where you left off.";

/// Go `resumeBackgroundNote`.
pub const RESUME_BACKGROUND_NOTE: &str = "[switchboard] Switchboard restarted while your background agents or commands were running, so they stopped and will not report back. Check where things stand and start again whatever still needs doing.";

/// What `Hub::restore` does for a session loaded from state.json (Go `newHub` switch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreKind {
    /// `m.Launched && m.Host == ""`: replay history now.
    History,
    /// `m.HostProc != ""`: re-adopt the process once the host connects.
    Adopt,
    /// `m.Launched` on a host: replay history once it connects.
    LateHistory,
    Nothing,
}

/// Everything Go's `h.mu` guards.
#[derive(Default)]
pub struct HubInner {
    pub settings: Settings,
    pub agents: Vec<Arc<Agent>>,
    pub archived: Vec<Arc<Agent>>,
    pub done_goals: HashMap<String, GoTime>,
    pub views: Vec<Arc<dyn ViewSink>>,

    pub launch_update_failure: String,

    pub disp: DispCheck,
    pub reports: Vec<String>,
    pub report_timer: Option<Arc<Timer>>,
    pub reported_at: GoTime,
    pub cmds: HashMap<String, Vec<SlashCmd>>,
    pub claude_models: Vec<String>,
    pub limits: BTreeMap<String, Limits>,
    pub limit_why: HashMap<String, String>,
    pub logins: HashMap<String, Login>,
    pub usage_reading: HashMap<String, bool>,
    pub interrupted: Vec<Arc<Agent>>,
    pub update_tag: String,
    pub update_asked: bool,
    pub restart: Option<Arc<dyn Fn() -> anyhow::Result<()> + Send + Sync>>,
    pub updater: Option<Arc<dyn Updater>>,
    pub mcp: Option<Arc<dyn McpServer>>,
    pub browser: Option<Arc<dyn BrowserHost>>,
    pub ui_starts: i64,
    pub ui_skip: bool,
    pub script_starts: i64,
    pub scripts_off: bool,
    /// Go `map[*Agent]Draft`, keyed by `Agent::uid`.
    pub drafts: HashMap<u64, Draft>,
    pub bar_draft: Draft,
    pub draft_save: Option<Arc<Timer>>,
    /// Go `hostConfs` (nil until hosts are applied).
    pub host_confs: Option<BTreeMap<String, HostConfig>>,
    pub host_queue: HashMap<String, Vec<Box<dyn FnOnce() + Send>>>,
    pub dropped: HashMap<String, Vec<Arc<Agent>>>,
    pub host_models: HashMap<String, HashMap<String, Vec<String>>>,
    /// Go `map[string]*hostd.Host`; opaque to sb-core (owned by sb-hosts-hub).
    pub old_helpers: HashMap<String, Arc<dyn Any + Send + Sync>>,
    pub old_dials: HashMap<String, Arc<Mutex<()>>>,
    pub host_retry: Option<Arc<Timer>>,
    pub cleanups: Vec<PendingCleanup>,
    pub link: Option<InstallLink>,
    pub host_down: HashMap<String, bool>,
    /// Sessions loaded from state.json waiting for `Hub::restore`.
    pub restore_plan: Vec<(Arc<Agent>, RestoreKind)>,
}

/// Go `*Hub`.
pub struct Hub {
    pub bins: BTreeMap<String, String>,
    pub path: String,
    pub mu: Mutex<HubInner>,
    /// Go `Dispatcher` (set once in `newHub`).
    pub dispatcher: Arc<Agent>,
    pub save_mu: Mutex<()>,
    /// Go `procMu` + `procs`: local process ids started through `start_process`.
    pub procs: Mutex<HashSet<u32>>,
    pub stage_mu: Mutex<()>,
    pub slot_mu: Mutex<()>,
    pub apply_mu: Mutex<()>,

    pub watching_usage: AtomicBool,
    pub quitting: AtomicBool,
    pub idle_restart: AtomicBool,
    pub restarting: AtomicBool,
    pub first_run: AtomicBool,
    pub holding: AtomicBool,
    pub cloud_polling: AtomicBool,
    pub demo: AtomicBool,
    pub sample: AtomicBool,

    // Up-calls, installed by the binary (see ARCH.md).
    pub scripts: RwLock<Arc<dyn ScriptHost>>,
    pub hosts_hub: RwLock<Arc<dyn HostsHub>>,
    pub drivers: RwLock<Option<Arc<dyn DriverFactory>>>,
    pub changes_host: RwLock<Arc<dyn ChangesHost>>,
}

struct NoScripts;
impl ScriptHost for NoScripts {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// Go `dispatcherHome` (dispatcher_host.go).
pub fn dispatcher_home(on: &str) -> String {
    if !on.is_empty() {
        return "~".into();
    }
    home_dir()
}

/// Go `kwv` (scripts.go): keyword argument representation for `ScriptHost::event`.
pub fn kwv(name: &str) -> Value {
    let mut m = JsonMap::new();
    m.insert("kw".into(), Value::String(name.to_string()));
    Value::Object(m)
}

/// Go `worktree` helper (`wt(m)` in git.go).
pub fn worktree_of(m: &Meta) -> sb_repo::Worktree {
    sb_repo::Worktree {
        cwd: m.cwd.clone(),
        repo: m.repo.clone(),
        worktree: m.worktree.clone(),
        branch: m.work_branch.clone(),
        ignored: m.setup_ignored.clone(),
    }
}

/// Go `worktreeHome(on)` (git.go).
pub fn worktree_home(h: Option<&Hub>, on: &str) -> String {
    if on.is_empty() {
        let base = sb_platform::data_dir().unwrap_or_else(|_| std::env::temp_dir());
        return base.join("switchboard").join("worktrees").to_string_lossy().into_owned();
    }
    let Some(host) = h.and_then(|hub| hub.hosts().host_for(on)) else {
        return String::new();
    };
    let Ok(info) = host.info(&sb_hosts::Ctx::background()) else {
        return String::new();
    };
    if info.data.is_empty() {
        return String::new();
    }
    format!("{}/switchboard/worktrees", info.data)
}

/// Go `imageStoreDir` (image_widget.go).
pub fn image_store_dir(h: &Hub, id: &str) -> String {
    if h.path.is_empty() || id.is_empty() {
        return String::new();
    }
    let dir = Path::new(&h.path).parent().unwrap_or_else(|| Path::new(""));
    dir.join("widget-images").join(id).to_string_lossy().into_owned()
}

/// Go `transcriptCache` (claude.go).
pub fn transcript_cache(m: &Meta) -> String {
    let Ok(base) = sb_platform::data_dir() else {
        return String::new();
    };
    base.join("switchboard")
        .join("transcripts")
        .join(sb_repo::slug(&m.host))
        .join(format!("{}.jsonl", m.id))
        .to_string_lossy()
        .into_owned()
}

impl Hub {
    /// Go `newHub(bins, path)`: read state.json and build every agent. Side effects
    /// that need the up-calls (history replay, adopt, branch refresh) wait for
    /// [`Hub::restore`], which the binary calls after installing them.
    pub fn new(bins: BTreeMap<String, String>, path: &str) -> Arc<Hub> {
        let loaded = state::load(path);
        Arc::new_cyclic(|w: &Weak<Hub>| {
            let mut inner = HubInner { settings: Settings::defaults(), ..Default::default() };
            let mut dispatcher = None;
            if let Some(mut s) = loaded.saved {
                crate::sprite::keep_custom_sprites(&mut s.settings.sprites, &mut s.settings.sprites_off);
                inner.settings = s.settings;
                inner.cleanups = s.cleanups; // retried by HostsHub::cleanup_loaded in restore()
                inner.ui_starts = s.ui_starts;
                inner.script_starts = s.script_starts;
                inner.scripts_off = s.scripts_off;
                inner.limits = s.limits;
                inner.bar_draft = Draft { text: s.bar_draft, images: vec![] };
                for g in &s.done_goals {
                    inner.done_goals.insert(g.clone(), s.done_at.get(g).copied().unwrap_or_default());
                }
                if let Some(mut dm) = s.dispatcher.clone() {
                    dm.archived = GoTime::zero();
                    let d = Agent::new(w.clone(), dm);
                    if let Some(t) = s.drafts.get(&d.meta().id).filter(|t| !t.is_empty()) {
                        inner.drafts.insert(d.uid, Draft { text: t.clone(), images: vec![] });
                    }
                    dispatcher = Some(d);
                }
                for m in s.sessions {
                    let a = Agent::new(w.clone(), m.clone());
                    let kind = if m.launched && m.host.is_empty() {
                        RestoreKind::History
                    } else if !m.host_proc.is_empty() {
                        RestoreKind::Adopt
                    } else if m.launched {
                        RestoreKind::LateHistory
                    } else {
                        RestoreKind::Nothing
                    };
                    {
                        let mut i = a.mu.lock();
                        i.state = restored_state(&m.last);
                        i.last_at_quit = m.last.clone();
                        if !m.host_proc.is_empty() {
                            i.state = State::Working;
                            i.activity = format!("Reconnecting to {}", m.host);
                        }
                        if m.held {
                            i.enqueue_with(&m.brief, "dispatcher", vec![]);
                        }
                    }
                    if a.mu.lock().state == State::Interrupted {
                        inner.interrupted.push(a.clone());
                    }
                    inner.restore_plan.push((a.clone(), kind));
                    if let Some(t) = s.drafts.get(&m.id).filter(|t| !t.is_empty()) {
                        inner.drafts.insert(a.uid, Draft { text: t.clone(), images: vec![] });
                    }
                    inner.agents.push(a);
                }
                for m in s.archived {
                    if s.dispatcher.as_ref().is_some_and(|d| d.id == m.id) {
                        continue;
                    }
                    inner.archived.push(Agent::new(w.clone(), m));
                }
            }
            if inner.settings.theme.is_empty() {
                inner.settings.theme = "Graphite".into();
            }
            let dispatcher = dispatcher.unwrap_or_else(|| {
                Agent::new(
                    w.clone(),
                    Meta {
                        id: new_id(),
                        title: "Dispatcher".into(),
                        cwd: home_dir(),
                        mode: "default".into(),
                        created: GoTime::now(),
                        ..Default::default()
                    },
                )
            });
            fix_dispatcher_place(&mut inner.settings);
            {
                let mut d = dispatcher.mu.lock();
                if d.meta.host != inner.settings.dispatcher_host {
                    d.meta.id = new_id();
                    d.meta.thread.clear();
                    d.meta.launched = false;
                    d.meta.host_proc.clear();
                    d.meta.cwd = dispatcher_home(&inner.settings.dispatcher_host);
                }
                d.meta.host = inner.settings.dispatcher_host.clone();
                d.meta.account = inner.settings.dispatcher_account.clone();
            }
            let holding = inner.agents.iter().any(|a| a.mu.lock().meta.held);
            Hub {
                bins,
                path: path.to_string(),
                mu: Mutex::new(inner),
                dispatcher,
                save_mu: Mutex::new(()),
                procs: Mutex::new(HashSet::new()),
                stage_mu: Mutex::new(()),
                slot_mu: Mutex::new(()),
                apply_mu: Mutex::new(()),
                watching_usage: AtomicBool::new(false),
                quitting: AtomicBool::new(false),
                idle_restart: AtomicBool::new(false),
                restarting: AtomicBool::new(false),
                first_run: AtomicBool::new(loaded.first_run),
                holding: AtomicBool::new(holding),
                cloud_polling: AtomicBool::new(false),
                demo: AtomicBool::new(false),
                sample: AtomicBool::new(false),
                scripts: RwLock::new(Arc::new(NoScripts)),
                hosts_hub: RwLock::new(Arc::new(LocalOnly)),
                drivers: RwLock::new(None),
                changes_host: RwLock::new(Arc::new(NoChanges)),
            }
        })
    }

    /// Run the start-up side effects of Go `newHub` that need the up-calls:
    /// retry loaded cleanups, replay/adopt sessions, refresh branches, restore the dispatcher.
    pub fn restore(self: &Arc<Self>) {
        let (plan, cleanups) = {
            let mut i = self.mu.lock();
            (std::mem::take(&mut i.restore_plan), i.cleanups.clone())
        };
        let hh = self.hosts();
        for c in &cleanups {
            hh.cleanup_loaded(c);
        }
        for (a, kind) in plan {
            let m = a.meta();
            match kind {
                RestoreKind::History => a.drv().history(&a),
                RestoreKind::Adopt => {
                    let (h2, a2) = (hh.clone(), a.clone());
                    hh.queue_on_host(&m.host, Box::new(move || h2.adopt(&a2)));
                }
                RestoreKind::LateHistory => {
                    let (h2, a2) = (hh.clone(), a.clone());
                    hh.queue_on_host(&m.host, Box::new(move || h2.late_history(&a2)));
                }
                RestoreKind::Nothing => {}
            }
            if m.cloud.as_ref().is_some_and(|c| c.kind == "claude") {
                if let Some(d) = self.drivers.read().as_ref() {
                    d.restore_cloud(&a);
                }
            }
            let a_branch = a.clone();
            std::thread::spawn(move || a_branch.refresh_branch());
        }
        self.restore_dispatcher();
    }

    /// Go `restoreDispatcher` (dispatcher_host.go).
    pub fn restore_dispatcher(self: &Arc<Self>) {
        let d = self.dispatcher.clone();
        let m = d.meta();
        if !m.host_proc.is_empty() {
            self.queue_cleanup(PendingCleanup { meta: m.clone(), proc: m.host_proc.clone(), ..Default::default() });
            d.mu.lock().meta.host_proc.clear();
        }
        if !m.launched {
        } else if m.host.is_empty() {
            d.drv().history(&d);
        } else {
            let hh = self.hosts();
            let h2 = hh.clone();
            hh.queue_on_host(&m.host, Box::new(move || h2.late_history(&d)));
        }
    }

    /// Go `queueCleanup`: record a cleanup, start retrying it, and save.
    pub fn queue_cleanup(self: &Arc<Self>, c: PendingCleanup) {
        self.mu.lock().cleanups.push(c.clone());
        self.hosts().cleanup_loaded(&c);
        let h = self.clone();
        std::thread::spawn(move || h.save());
    }

    // ------------------------------------------------------------ up-call install

    pub fn install_scripts(&self, s: Arc<dyn ScriptHost>) {
        *self.scripts.write() = s;
    }
    pub fn install_hosts(&self, h: Arc<dyn HostsHub>) {
        *self.hosts_hub.write() = h;
    }
    pub fn install_drivers(&self, d: Arc<dyn DriverFactory>) {
        *self.drivers.write() = Some(d);
    }
    pub fn install_changes(&self, c: Arc<dyn ChangesHost>) {
        *self.changes_host.write() = c;
    }
    pub fn install_mcp(&self, m: Arc<dyn McpServer>) {
        self.mu.lock().mcp = Some(m);
    }
    pub fn install_browser(&self, b: Arc<dyn BrowserHost>) {
        self.mu.lock().browser = Some(b);
    }
    pub fn install_updater(&self, u: Arc<dyn Updater>) {
        self.mu.lock().updater = Some(u);
    }

    pub fn scripts(&self) -> Arc<dyn ScriptHost> {
        self.scripts.read().clone()
    }
    pub fn hosts(&self) -> Arc<dyn HostsHub> {
        self.hosts_hub.read().clone()
    }
    pub fn changes(&self) -> Arc<dyn ChangesHost> {
        self.changes_host.read().clone()
    }
    pub fn mcp(&self) -> Option<Arc<dyn McpServer>> {
        self.mu.lock().mcp.clone()
    }
    pub fn browser(&self) -> Option<Arc<dyn BrowserHost>> {
        self.mu.lock().browser.clone()
    }

    /// Go `driverFor` + the demo override in `newAgent`.
    pub fn driver_for(&self, provider: &str, cloud: bool) -> Arc<dyn Driver> {
        match self.drivers.read().as_ref() {
            Some(f) => f.driver_for(provider, cloud, self.demo.load(Ordering::SeqCst)),
            None => Arc::new(crate::agent::NullDriver),
        }
    }

    /// Go `h.cloudSend(a, text)`.
    pub fn cloud_send(&self, a: &Arc<Agent>, text: &str) -> anyhow::Result<()> {
        match self.drivers.read().as_ref() {
            Some(f) => f.cloud_send(a, text),
            None => anyhow::bail!("cloud driver not installed"),
        }
    }

    // ------------------------------------------------------------ accessors & settings

    /// Go `Agents`.
    pub fn agents(&self) -> Vec<Arc<Agent>> {
        self.mu.lock().agents.clone()
    }

    /// Go `Archived`.
    pub fn archived(&self) -> Vec<Arc<Agent>> {
        self.mu.lock().archived.clone()
    }

    /// Go `Settings`.
    pub fn settings(&self) -> Settings {
        self.mu.lock().settings.clone()
    }

    /// Go `UpdateSettings`.
    pub fn update_settings(&self, f: impl FnOnce(&mut Settings)) {
        self.update_settings_inner(f, false);
    }

    /// Go `UseUI`: update settings and end any skipped-interface run.
    pub fn use_ui(&self, f: impl FnOnce(&mut Settings)) {
        self.update_settings_inner(f, true);
    }

    fn update_settings_inner(&self, f: impl FnOnce(&mut Settings), end_skip: bool) {
        let (accounts_changed, apply_hosts) = {
            let mut i = self.mu.lock();
            let accounts = crate::usage::accounts_of(&i.settings);
            f(&mut i.settings);
            fix_dispatcher_place(&mut i.settings);
            let changed = accounts != crate::usage::accounts_of(&i.settings);
            if end_skip {
                i.ui_skip = false;
            }
            (changed, i.host_confs.is_some())
        };
        if let Some(m) = self.mcp() {
            m.place_dispatcher();
        }
        self.save();
        if apply_hosts {
            let hh = self.hosts();
            std::thread::spawn(move || hh.apply_hosts());
        }
        if accounts_changed && self.watching_usage.load(Ordering::SeqCst) {
            // core-B's usage module will trigger limit reads when wired.
        }
        self.each(|v| v.settings_changed());
    }

    /// Go `SetDispatcherModel`.
    pub fn set_dispatcher_model(self: &Arc<Self>, model: &str) {
        let d = self.dispatcher.clone();
        d.mu.lock().meta.model = model.to_string();
        self.save();
        d.changed();
    }

    /// Go `dispatcherModelChoices`.
    pub fn dispatcher_model_choices(&self) -> (Vec<String>, usize) {
        let meta = self.dispatcher.snapshot().meta;
        let provider = crate::providers::provider_or_claude(&meta.provider);
        let mut names = vec!["Default".to_string()];
        let more = match provider {
            "codex" => crate::models::codex_model_names(),
            "claude" => {
                let list = self.mu.lock().claude_models.clone();
                if list.is_empty() {
                    crate::models::static_model_names("claude")
                } else {
                    list
                }
            }
            other => crate::models::static_model_names(other),
        };
        names.extend(more);
        let model = meta.model;
        if !model.is_empty() && index_of(&names, &model) == 0 && names[0] != model {
            names.push(model.clone());
        }
        let idx = index_of(&names, &model);
        (names, idx)
    }

    // ------------------------------------------------------------ repo helpers

    /// Go `RepoBusy`.
    pub fn repo_busy(&self, on: &str, dir: &str) -> bool {
        let root = self.repo_root(on, dir);
        if root.is_empty() {
            return false;
        }
        for a in self.agents() {
            let m = a.snapshot().meta;
            if m.host == on && m.repo == root {
                return true;
            }
        }
        false
    }

    // ------------------------------------------------------------ sessions lifecycle

    /// Go `Hub.New(m, worktree)`: create a new session (optionally in a new git worktree).
    pub fn new_session(self: &Arc<Self>, mut m: Meta, worktree: bool) -> anyhow::Result<Arc<Agent>> {
        if m.title.is_empty() {
            m.title = Path::new(&m.cwd)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| m.cwd.clone());
        }
        if m.cloud.is_none() {
            self.check_policy_mode(&m.host, &m.cwd, &m.mode)?;
        }
        m.id = new_id();
        m.created = GoTime::now();
        if m.provider == "claude" {
            m.provider.clear();
        }
        let cwd = m.cwd.clone();
        m.repo = self.repo_root(&m.host, &m.cwd);
        let mut note = String::new();
        if worktree && !m.repo.is_empty() {
            let home = worktree_home(Some(self), &m.host);
            if home.is_empty() {
                anyhow::bail!("{}: {}", m.host, sb_hosts::HostError::Offline);
            }
            let wt_name = format!("{}-{}", sb_repo::slug(&m.title), &m.id[..m.id.len().min(4)]);
            let w = if m.host.is_empty() {
                sb_repo::Direct::default().add_worktree(&m.cwd, &home, &wt_name, &m.base)?
            } else {
                let host = self
                    .hosts()
                    .host_for(&m.host)
                    .ok_or_else(|| anyhow::anyhow!("{}: {}", m.host, sb_hosts::HostError::Offline))?;
                sb_repo::transport::for_host(host).add_worktree(&m.cwd, &home, &wt_name, &m.base)?
            };
            m.cwd = w.path;
            m.work_branch = w.branch;
            m.worktree = w.top;
            note = w.note;
        }
        let goal = m.goal.clone();
        let host = m.host.clone();
        let has_wt = !m.worktree.is_empty();
        let a = Agent::new(Arc::downgrade(self), m);
        {
            let mut i = a.mu.lock();
            if !note.is_empty() {
                i.start_note = note.clone();
                i.add_entry(Entry { kind: EntryKind::Note, text: note, ..Default::default() });
            }
            if has_wt {
                i.setting_up = true;
                i.state = State::Starting;
                i.activity = "Setting up".into();
            }
        }
        if has_wt {
            let a2 = a.clone();
            std::thread::spawn(move || a2.set_up());
        }
        {
            let mut i = self.mu.lock();
            i.agents.push(a.clone());
            if host.is_empty() {
                i.settings.last_cwd = cwd;
            }
        }
        self.reopen_goal(&goal);
        if let Some(r) = self.operator_run_for(a.snapshot().meta) {
            r.log_start();
        }
        let a_branch = a.clone();
        std::thread::spawn(move || a_branch.refresh_branch());
        self.save();
        self.each(|v| v.agent_added(&a));
        self.scripts().event("session-added", Some(&a), None);
        Ok(a)
    }

    /// Go `recentFolders`.
    pub fn recent_folders(&self, first: &str) -> Vec<String> {
        let mut metas: Vec<Meta> = self.agents().into_iter().map(|a| a.snapshot().meta).collect();
        metas.sort_by(|a, b| b.created.cmp(&a.created));
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut add = |p: &str| {
            if !p.is_empty() && seen.insert(p.to_string()) {
                out.push(p.to_string());
            }
        };
        add(first);
        add(&self.settings().last_cwd);
        for m in &metas {
            if m.host.is_empty() {
                add(session_folder(m));
            }
        }
        out
    }

    /// Go `Hub.Remove`.
    pub fn remove(self: &Arc<Self>, a: &Arc<Agent>, mut drop_worktree: bool) {
        if Arc::ptr_eq(a, &self.dispatcher) {
            return;
        }
        if drop_worktree && self.worktree_heir(a, &a.snapshot().meta).is_some() {
            drop_worktree = false;
        }
        let (h2, a2) = (self.clone(), a.clone());
        self.wrap_up(a, "removed", move || h2.remove_now(&a2, drop_worktree), false);
    }

    /// Go `worktreeHeir`.
    pub fn worktree_heir(&self, a: &Arc<Agent>, m: &Meta) -> Option<Arc<Agent>> {
        if m.worktree.is_empty() {
            return None;
        }
        for o in self.agents().into_iter().chain(self.archived()) {
            if Arc::ptr_eq(&o, a) {
                continue;
            }
            let om = o.snapshot().meta;
            if om.host == m.host && crate::start_guard::within_on(&m.host, &m.worktree, &om.cwd) {
                return Some(o);
            }
        }
        None
    }

    /// Go `Hub.remove`.
    pub fn remove_now(self: &Arc<Self>, a: &Arc<Agent>, mut drop_worktree: bool) {
        let proc = a.snapshot().meta.host_proc;
        a.halt();
        let meta = a.snapshot().meta;
        if let Some(heir) = self.worktree_heir(a, &meta) {
            drop_worktree = false;
            {
                let mut hi = heir.mu.lock();
                if hi.meta.worktree.is_empty() {
                    hi.meta.worktree = meta.worktree.clone();
                    hi.meta.work_branch = meta.work_branch.clone();
                    hi.meta.setup_ignored = meta.setup_ignored.clone();
                }
            }
            heir.changed();
        }
        if !meta.host.is_empty() && self.hosts().host_state(&meta.host) != HostState::Connected {
            self.queue_cleanup(PendingCleanup {
                meta: meta.clone(),
                proc,
                remove: true,
                worktree: drop_worktree,
            });
            drop_worktree = false;
        } else if !meta.repo.is_empty() {
            self.drop_checkpoints(&meta.host, &meta.repo, &meta.id);
        }
        let dir = image_store_dir(self, &meta.id);
        if !dir.is_empty() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        if !meta.host.is_empty() {
            let c = transcript_cache(&meta);
            if !c.is_empty() {
                let _ = std::fs::remove_file(&c);
            }
        }
        if drop_worktree {
            if let Err(err) = self.remove_worktree(&meta) {
                eprintln!("remove worktree {}: {err}", meta.worktree);
            }
        }
        let (was_archived, mcp, br) = {
            let mut i = self.mu.lock();
            i.agents.retain(|x| !Arc::ptr_eq(x, a));
            let was_archived = i.archived.iter().any(|x| Arc::ptr_eq(x, a));
            i.archived.retain(|x| !Arc::ptr_eq(x, a));
            i.drafts.remove(&a.uid);
            (was_archived, i.mcp.clone(), i.browser.clone())
        };
        if let Some(m) = mcp {
            m.forget(a);
        }
        if let Some(b) = br {
            let a2 = a.clone();
            std::thread::spawn(move || b.close(&a2));
        }
        self.changes().forget_changes(a);
        self.save();
        self.each(|v| {
            v.agent_removed(a);
            if was_archived {
                v.archived_changed();
            }
        });
    }

    pub(crate) fn drop_checkpoints(&self, on: &str, repo: &str, id: &str) {
        if on.is_empty() {
            sb_repo::Direct::default().drop_checkpoints(repo, id);
        } else if let Some(host) = self.hosts().host_for(on) {
            sb_repo::transport::for_host(host).drop_checkpoints(repo, id);
        }
    }

    pub(crate) fn remove_worktree(&self, m: &Meta) -> anyhow::Result<()> {
        let wt = worktree_of(m);
        if m.host.is_empty() {
            sb_repo::Direct::default().remove_worktree(&wt)
        } else {
            let host = self
                .hosts()
                .host_for(&m.host)
                .ok_or_else(|| anyhow::anyhow!("{}: host unreachable", m.host))?;
            sb_repo::transport::for_host(host).remove_worktree(&wt)
        }
    }

    pub(crate) fn worktree_leftovers(&self, m: &Meta) -> anyhow::Result<String> {
        let wt = worktree_of(m);
        if m.host.is_empty() {
            sb_repo::Direct::default().leftovers(&wt)
        } else {
            let host = self
                .hosts()
                .host_for(&m.host)
                .ok_or_else(|| anyhow::anyhow!("{}: host unreachable", m.host))?;
            sb_repo::transport::for_host(host).leftovers(&wt)
        }
    }

    pub(crate) fn worktree_top(&self, m: &Meta) -> String {
        let wt = worktree_of(m);
        if m.host.is_empty() {
            sb_repo::Direct::default().worktree_top(&wt)
        } else if let Some(host) = self.hosts().host_for(&m.host) {
            sb_repo::transport::for_host(host).worktree_top(&wt)
        } else {
            m.worktree.clone()
        }
    }

    // ------------------------------------------------------------ goals

    /// Go `GoalDone`.
    pub fn goal_done(&self, name: &str) -> bool {
        !name.is_empty() && self.mu.lock().done_goals.contains_key(name)
    }

    /// Go `GoalDoneAt`.
    pub fn goal_done_at(&self, name: &str) -> GoTime {
        self.mu.lock().done_goals.get(name).copied().unwrap_or_default()
    }

    /// Go `goalSessions`.
    pub fn goal_sessions(&self, name: &str) -> Vec<Arc<Agent>> {
        if name.is_empty() {
            return Vec::new();
        }
        self.agents().into_iter().filter(|a| a.snapshot().meta.goal == name).collect()
    }

    /// Go `SetGoalDone`.
    pub fn set_goal_done(self: &Arc<Self>, name: &str, done: bool, by_user: bool) -> bool {
        if name.is_empty() {
            return false;
        }
        let changed = {
            let mut i = self.mu.lock();
            let was = i.done_goals.contains_key(name);
            if was == done {
                false
            } else {
                if done {
                    i.done_goals.insert(name.to_string(), GoTime::now());
                } else {
                    i.done_goals.remove(name);
                }
                true
            }
        };
        if !changed {
            return false;
        }
        let list = self.goal_sessions(name);
        if done {
            for a in &list {
                let a2 = a.clone();
                self.wrap_up(a, "goal done", move || a2.halt(), false);
            }
        }
        self.save();
        self.each(|v| v.goals_changed());
        let mut extra = JsonMap::new();
        extra.insert("goal".into(), Value::String(name.to_string()));
        extra.insert("by-user".into(), Value::Bool(by_user));
        let ev = if done { "goal-done" } else { "goal-reopened" };
        self.scripts().event(ev, None, Some(extra));
        if by_user && list.iter().any(|a| reports_to_dispatcher(&a.snapshot().meta.parent)) {
            let what = if done {
                "marked the goal done; its sessions were stopped"
            } else {
                "reopened the goal"
            };
            self.mu.lock().reports.push(format!("{name}: the user {what}."));
            self.flush_reports();
        }
        true
    }

    /// Go `goalLeftovers`.
    pub fn goal_leftovers(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        for a in self.goal_sessions(name) {
            let m = a.snapshot().meta;
            if m.worktree.is_empty() {
                continue;
            }
            let left = match self.worktree_leftovers(&m) {
                Ok(l) => l,
                Err(_) => "changes Switchboard could not check".into(),
            };
            if !left.is_empty() {
                let top = self.worktree_top(&m);
                let shown = if m.host.is_empty() { short_path(&top) } else { top };
                out.push(format!("{}'s worktree at {shown} on branch {} has {left}", m.title, m.work_branch));
            }
        }
        out
    }

    /// Go `RemoveGoal`.
    pub fn remove_goal(self: &Arc<Self>, name: &str, keep_work: bool, by_user: bool) -> usize {
        if name.is_empty() {
            return 0;
        }
        let list = self.goal_sessions(name);
        let dispatched = list.iter().any(|a| reports_to_dispatcher(&a.snapshot().meta.parent));
        let mut gone = 0;
        for a in &list {
            let m = a.snapshot().meta;
            let mut drop = !m.worktree.is_empty();
            if drop && keep_work {
                drop = matches!(self.worktree_leftovers(&m), Ok(l) if l.is_empty());
            }
            if self.remove_in_bulk(a, drop) {
                gone += 1;
            }
        }
        if gone == list.len() {
            self.mu.lock().done_goals.remove(name);
        }
        self.save();
        self.each(|v| v.goals_changed());
        if gone == list.len() {
            let mut extra = JsonMap::new();
            extra.insert("goal".into(), Value::String(name.to_string()));
            extra.insert("by-user".into(), Value::Bool(by_user));
            self.scripts().event("goal-removed", None, Some(extra));
        }
        if by_user && dispatched {
            self.mu
                .lock()
                .reports
                .push(format!("{name}: the user removed the goal and its sessions."));
            self.flush_reports();
        }
        gone
    }

    /// Go `removeInBulk`.
    pub fn remove_in_bulk(self: &Arc<Self>, a: &Arc<Agent>, drop_worktree: bool) -> bool {
        a.skip_idle_reflection();
        self.remove(a, drop_worktree);
        !self.agents().iter().any(|x| Arc::ptr_eq(x, a))
    }

    /// Go `reopenGoal`.
    pub fn reopen_goal(self: &Arc<Self>, name: &str) {
        if self.goal_done(name) {
            self.set_goal_done(name, false, false);
        }
    }

    /// Go `Rename`.
    pub fn rename(self: &Arc<Self>, a: &Arc<Agent>, title: &str) {
        a.mu.lock().meta.title = title.to_string();
        self.save();
        a.changed();
    }

    // ------------------------------------------------------------ shutdown & resume

    /// Go `StopAll`: mark quitting, cancel reflections, save state, kill remote procs
    /// in parallel, end local process trees within `QUIT_GRACE`, detach kept hosts, close hosts.
    pub fn stop_all(&self) {
        {
            let _g = self.procs.lock();
            self.quitting.store(true, Ordering::SeqCst);
        }
        for a in self.agents() {
            let r = a.mu.lock().refl.clone();
            let Some(r) = r else { continue };
            let thens = {
                let mut ri = r.mu.lock();
                ri.ending = true;
                std::mem::take(&mut ri.thens)
            };
            r.cancel();
            for then in thens {
                then();
            }
        }
        let hh = self.hosts();
        let mut kept: BTreeSet<String> = BTreeSet::new();
        let mut remote: Vec<Arc<crate::proc::Proc>> = Vec::new();
        let mut all = self.agents();
        all.push(self.dispatcher.clone());
        for a in &all {
            let mut i = a.mu.lock();
            if !Arc::ptr_eq(a, &self.dispatcher) && !i.stop_asked && i.refl.is_none() && hh.keeps_running(&i.meta) {
                kept.insert(i.meta.host.clone());
            } else if !i.meta.host_proc.is_empty() {
                let proc = std::mem::take(&mut i.meta.host_proc);
                let meta = i.meta.clone();
                self.mu.lock().cleanups.push(PendingCleanup { meta, proc, ..Default::default() });
            }
        }
        self.save();
        if let Some(br) = self.browser() {
            br.shutdown();
        }
        for a in &all {
            let m = a.snapshot().meta;
            if kept.contains(&m.host) && !m.host_proc.is_empty() {
                continue;
            }
            a.release();
            if let Some(p) = a.proc() {
                if !m.host.is_empty() {
                    remote.push(p);
                }
            }
        }
        let mut kill_threads = Vec::new();
        for p in remote {
            if !p.done.is_closed() {
                if let Some(hp) = p.hp.get().cloned() {
                    kill_threads.push(std::thread::spawn(move || hp.kill()));
                }
            }
        }
        let pids: Vec<u32> = self.procs.lock().iter().copied().collect();
        if !pids.is_empty() {
            #[cfg(unix)]
            sb_sys::end_trees(&pids, QUIT_GRACE);
        }
        for t in kill_threads {
            let _ = t.join();
        }
        hh.detach_kept(&kept);
        hh.close_all();
    }

    /// Go `takeInterrupted`.
    pub fn take_interrupted(&self) -> Vec<Arc<Agent>> {
        let list = std::mem::take(&mut self.mu.lock().interrupted);
        list.into_iter().filter(|a| a.snapshot().state == State::Interrupted).collect()
    }

    /// Go `Resume`.
    pub fn resume(self: &Arc<Self>, list: &[Arc<Agent>]) {
        for a in list {
            let s = a.snapshot();
            if s.state == State::Interrupted && s.meta.last == "background" {
                let a2 = a.clone();
                std::thread::spawn(move || a2.send_from(RESUME_BACKGROUND_NOTE, "switchboard"));
            } else if s.state == State::Interrupted {
                let a2 = a.clone();
                std::thread::spawn(move || a2.send_from(RESUME_NOTE, "switchboard"));
            }
        }
    }

    // ------------------------------------------------------------ views & notifications

    /// Go `attach`.
    pub fn attach(&self, v: Arc<dyn ViewSink>) {
        self.mu.lock().views.push(v);
    }

    /// Go `detach`.
    pub fn detach(&self, v: &Arc<dyn ViewSink>) {
        self.mu.lock().views.retain(|x| !Arc::ptr_eq(x, v));
    }

    /// Go `each`: call `f` for every view, outside the lock.
    pub fn each(&self, f: impl Fn(&Arc<dyn ViewSink>)) {
        let vs = self.mu.lock().views.clone();
        for v in &vs {
            f(v);
        }
    }

    /// Go `notify`.
    pub fn notify(self: &Arc<Self>, a: &Arc<Agent>) {
        self.each(|v| v.agent_changed(a));
        self.scripts().touch(a);
        if self.holding.load(Ordering::SeqCst) {
            let h = self.clone();
            std::thread::spawn(move || h.release_held());
        }
    }

    /// Go `alert`.
    pub fn alert(self: &Arc<Self>, a: &Arc<Agent>) {
        self.each(|v| v.cue(a, Cue::NeedsYou));
        self.notify_os("need", a, "Needs you");
        self.report(a, "needs the user");
        self.scripts().event("needs-you", Some(a), None);
    }

    /// Go `done`.
    pub fn done(self: &Arc<Self>, a: &Arc<Agent>) {
        if a.reflecting() {
            return;
        }
        self.each(|v| v.cue(a, Cue::Done));
        if Arc::ptr_eq(a, &self.dispatcher) {
            self.flush_reports();
            if let Some(m) = self.mcp() {
                m.place_dispatcher();
            }
            return;
        }
        self.changes().refresh_changes(a);
        self.scripts().turn_ended(a);
        let s = a.snapshot();
        match s.state {
            State::Failed => self.notify_os("fail", a, &format!("Failed: {}", one_line(&s.err))),
            State::Done => self.notify_os("done", a, "Done"),
            _ => {}
        }
        if s.state == State::Failed {
            self.report(a, &format!("failed: {}", one_line(&s.err)));
            let mut extra = JsonMap::new();
            extra.insert("outcome".into(), kwv("failed"));
            self.scripts().event("turn-end", Some(a), Some(extra));
        } else if s.entries.last().is_some_and(|e| e.kind == EntryKind::Error) {
            let last_text = s.entries.last().map(|e| e.text.as_str()).unwrap_or_default();
            self.report(a, &format!("stopped with an error: {}", one_line(last_text)));
            let mut extra = JsonMap::new();
            extra.insert("outcome".into(), kwv("error"));
            self.scripts().event("turn-end", Some(a), Some(extra));
        } else {
            if !user_turn(&s.meta.turn_by) {
                self.report(a, &format!("finished its turn{}", turn_by_report(&s.meta.turn_by)));
            }
            let mut extra = JsonMap::new();
            extra.insert("outcome".into(), kwv("done"));
            self.scripts().event("turn-end", Some(a), Some(extra));
        }
    }

    /// Go `report`.
    pub fn report(self: &Arc<Self>, a: &Arc<Agent>, what: &str) {
        let s = a.snapshot();
        if !reports_to_dispatcher(&s.meta.parent) {
            return;
        }
        let short_id = &s.meta.id[..s.meta.id.len().min(8)];
        let prov = crate::providers::provider_or_claude(&s.meta.provider);
        let line = if s.meta.parent != "dispatcher" {
            let script = s.meta.parent.strip_prefix("script:").unwrap_or(&s.meta.parent);
            format!("{} ({prov}, {short_id}, started by the user's script {script}) {what}.", s.meta.title)
        } else {
            format!("{} ({prov}, {short_id}) {what}.", s.meta.title)
        };
        let (mut line, keep) = self.scripts().report_line(a, &line);
        if !keep {
            return;
        }
        if !s.meta.goal.is_empty() {
            line = format!("{}: {line}", s.meta.goal);
        }
        let mut i = self.mu.lock();
        i.reports.push(line);
        if i.report_timer.is_none() {
            let until = if i.reported_at.is_zero() {
                Duration::ZERO
            } else {
                let target = i.reported_at.0 + chrono::Duration::from_std(REPORT_GAP).unwrap_or_default();
                let diff = target.signed_duration_since(GoTime::now().0);
                diff.to_std().unwrap_or(Duration::ZERO)
            };
            let wait = REPORT_WINDOW.max(until);
            let h = self.clone();
            i.report_timer = Some(Timer::after(wait, move || {
                h.mu.lock().report_timer = None;
                h.flush_reports();
            }));
        }
    }

    /// Go `flushReports`.
    pub fn flush_reports(self: &Arc<Self>) {
        let d = self.dispatcher.clone();
        if matches!(d.snapshot().state, State::Working | State::Starting | State::NeedsYou | State::Waiting) {
            return;
        }
        let rs = {
            let mut i = self.mu.lock();
            let rs = std::mem::take(&mut i.reports);
            if !rs.is_empty() {
                i.reported_at = GoTime::now();
            }
            rs
        };
        if !rs.is_empty() {
            let msg = format!("[switchboard]\n{}", rs.join("\n"));
            std::thread::spawn(move || d.send_from(&msg, "switchboard"));
        }
    }

    /// Go `noteInterrupted` (hosts.go): remember a session a host drop interrupted.
    pub fn note_interrupted(&self, a: &Arc<Agent>) {
        let on = a.mu.try_lock().map(|i| i.meta.host.clone()).unwrap_or_default();
        let mut i = self.mu.lock();
        let list = i.dropped.entry(on).or_default();
        if !list.iter().any(|x| Arc::ptr_eq(x, a)) {
            list.push(a.clone());
        }
    }

    // ------------------------------------------------------------ state.json

    /// Build the `Saved` value Go's `save` writes.
    pub fn saved(&self) -> Saved {
        let (mut s, agents, archived, mut done, drafts) = {
            let i = self.mu.lock();
            (
                Saved {
                    settings: i.settings.clone(),
                    ui_starts: i.ui_starts,
                    script_starts: i.script_starts,
                    scripts_off: i.scripts_off,
                    bar_draft: i.bar_draft.saved_text(),
                    cleanups: i.cleanups.clone(),
                    limits: i.limits.clone(),
                    ..Default::default()
                },
                i.agents.clone(),
                i.archived.clone(),
                i.done_goals.clone(),
                i.drafts.clone(),
            )
        };
        let keep_draft = |s: &mut Saved, a: &Agent, id: &str| {
            if let Some(d) = drafts.get(&a.uid) {
                let t = d.saved_text();
                if !t.is_empty() {
                    s.drafts.insert(id.to_string(), t);
                }
            }
        };
        for a in &agents {
            let i = a.mu.lock();
            s.sessions.push(i.saved_meta());
            keep_draft(&mut s, a, &i.meta.id);
            let g = &i.meta.goal;
            if !g.is_empty() {
                if let Some(at) = done.remove(g) {
                    s.done_goals.push(g.clone());
                    if !at.is_zero() {
                        s.done_at.insert(g.clone(), at);
                    }
                }
            }
        }
        for a in &archived {
            s.archived.push(a.mu.lock().saved_meta());
        }
        s.done_goals.sort();
        {
            let d = &self.dispatcher;
            let i = d.mu.lock();
            let m = i.saved_meta();
            keep_draft(&mut s, d, &i.meta.id);
            s.dispatcher = Some(m);
        }
        s
    }

    /// Go `save`: write state.json atomically (0600, dir 0700).
    pub fn save(&self) {
        if self.path.is_empty() {
            return;
        }
        let _g = self.save_mu.lock();
        let b = state::encode(&self.saved());
        if let Err(e) = state::write_atomic(&self.path, &b) {
            eprintln!("save: {e}");
        }
    }

    // ------------------------------------------------------------ processes

    /// Go `start` (the local host's Starter): spawn unless quitting, and track the pid.
    pub fn start_process(&self, cmd: &mut std::process::Command, low: bool) -> anyhow::Result<std::process::Child> {
        let mut procs = self.procs.lock();
        if self.quitting.load(Ordering::SeqCst) {
            return Err(HubError::Quitting.into());
        }
        #[cfg(unix)]
        let child = sb_sys::start_process(cmd, low)?;
        #[cfg(not(unix))]
        let child = {
            let _ = low;
            cmd.spawn()?
        };
        procs.insert(child.id());
        Ok(child)
    }

    /// Go `reaped`.
    pub fn reaped(&self, pid: u32) {
        self.procs.lock().remove(&pid);
    }
}

/// Go `fixDispatcherPlace` (dispatcher_host.go): drop a dispatcher host/account that
/// no longer exists.
pub fn fix_dispatcher_place(s: &mut Settings) {
    if !s.dispatcher_host.is_empty() && s.host(&s.dispatcher_host).is_none() {
        s.dispatcher_host.clear();
    }
    if s.account(&s.dispatcher_host, &s.dispatcher_account).is_none() {
        s.dispatcher_account.clear();
    }
}

/// Go `sessionFolder` (hub.go).
pub fn session_folder(m: &Meta) -> &str {
    if !m.work_branch.is_empty() && !m.repo.is_empty() {
        &m.repo
    } else {
        &m.cwd
    }
}

/// Go `titleFrom` (hub.go).
pub fn title_from(prompt: &str, dir: &str) -> String {
    for line in prompt.split('\n') {
        let line = line.trim();
        if !line.is_empty() {
            return clip(line, 40);
        }
    }
    Path::new(dir)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.to_string())
}

/// Go `clip` (view.go).
pub fn clip(s: &str, n: usize) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() > n {
        let keep = n.saturating_sub(1).max(1);
        let prefix: String = chars[..keep].iter().collect();
        return format!("{prefix}…");
    }
    collapsed
}

/// Go `indexOf` (view.go).
pub fn index_of(xs: &[String], x: &str) -> usize {
    xs.iter().position(|y| y == x).unwrap_or(0)
}

/// Go `leaveAfterReflecting` (hub.go).
pub fn leave_after_reflecting(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => "1 operator session leaves once it reflects.".into(),
        _ => format!("{n} operator sessions leave once they reflect."),
    }
}

/// Go `relaunchArgs` (main.go): strip `switchboard://...` install-link args before relaunching.
pub fn relaunch_args(args: &[String]) -> Vec<String> {
    args.iter()
        .filter(|a| !a.starts_with("switchboard://"))
        .cloned()
        .collect()
}

/// Go `mentionToken` (mention.go): find `@query` token ending at rune index `caret` (-1 = end).
pub fn mention_token(value: &str, caret: isize) -> Option<(usize, String)> {
    let r: Vec<char> = value.chars().collect();
    let caret = if caret < 0 || (caret as usize) > r.len() {
        r.len()
    } else {
        caret as usize
    };
    let mut i = caret;
    while i > 0 && !r[i - 1].is_whitespace() {
        i -= 1;
    }
    if i == caret || r[i] != '@' {
        return None;
    }
    let query: String = r[i + 1..caret].iter().collect();
    Some((i, query))
}

/// Go `rankFiles` (mention.go): rank project files for `@` file mention completion.
pub fn rank_files(files: &[String], q: &str, limit: usize) -> Vec<String> {
    let q = q.to_lowercase();
    let mut hits: Vec<(&String, i32)> = Vec::new();
    for p in files {
        let lp = p.to_lowercase();
        let base = Path::new(p)
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_else(|| lp.clone());
        let score = if q.is_empty() {
            3
        } else if base.starts_with(&q) {
            0
        } else if base.contains(&q) {
            1
        } else if lp.contains(&q) {
            2
        } else {
            -1
        };
        if score >= 0 {
            hits.push((p, score));
        }
    }
    hits.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.len().cmp(&b.0.len())));
    hits.into_iter().take(limit).map(|(p, _)| p.clone()).collect()
}

/// Go `insertMention` (mention.go): replace the `@query` at `caret` with `@path `.
pub fn insert_mention(value: &str, caret: isize, path: &str) -> String {
    let Some((start, _)) = mention_token(value, caret) else {
        return value.to_string();
    };
    let r: Vec<char> = value.chars().collect();
    let caret = if caret < 0 || (caret as usize) > r.len() {
        r.len()
    } else {
        caret as usize
    };
    let before: String = r[..start].iter().collect();
    let after: String = r[caret..].iter().collect();
    format!("{before}@{path} {}", after.trim_start_matches(' '))
}
