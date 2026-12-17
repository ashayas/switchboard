//! The script host (Go `scriptHost`): the runner thread and its fibers, loading
//! and reloading files, publishing what they registered, and invoking handlers
//! under a budget.
//!
//! Threading follows Go exactly. Every script call runs on a runner thread that
//! holds the runner lock (Go `sh.lk`). A handler that waits in `sb/await`
//! "parks": it hands the runner to a fresh thread, releases the lock, waits,
//! and takes the lock back before it continues (Go `park`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use parking_lot::{Condvar, Mutex};
use sb_core::traits::AgentRef;
use sb_core::State;
use sb_lisp::{Interp, Value};
use sb_uiscript::Node;

use crate::defs::*;
use crate::env::{RepoInfo, RepoScope, RepoScript, ScriptEnv};
use crate::interfaces::{ScriptHub, ScriptView, TileFlag};
use crate::reg::{ScriptChange, ScriptItem, ScriptReg};
use crate::store::ScriptStore;
use crate::util::{go_duration, union_keys};

type Job = Box<dyn FnOnce() + Send>;

/// Go `scriptCall`: who is running a script call and what it may do.
#[derive(Clone, Default)]
pub struct ScriptCall {
    /// The user ran it (a key or a command): it may allow prompts.
    pub gesture: bool,
    /// A load or a dry run: no side effects.
    pub dry: bool,
    /// It may wait in `sb/await` and start sessions.
    pub can_wait: bool,
    pub view: Option<Arc<dyn ScriptView>>,
    pub target: Option<AgentRef>,
    pub file: String,
}

impl std::fmt::Debug for ScriptCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptCall")
            .field("gesture", &self.gesture)
            .field("dry", &self.dry)
            .field("can_wait", &self.can_wait)
            .field("file", &self.file)
            .finish()
    }
}

/// Go `fiber`: one runner thread's turn; `handed` once it parked and gave the runner away.
#[derive(Default)]
pub(crate) struct Fiber {
    handed: AtomicBool,
}

/// Go `sh.lk`: a lock that a parked handler releases and retakes deep inside a call.
#[derive(Default)]
pub(crate) struct Gate {
    held: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    pub(crate) fn lock(&self) {
        let mut g = self.held.lock();
        while *g {
            self.cv.wait(&mut g);
        }
        *g = true;
    }
    pub(crate) fn unlock(&self) {
        *self.held.lock() = false;
        self.cv.notify_one();
    }
}

/// State Go keeps under the runner lock (`sh.lk`). Locked only briefly, never across a script call.
#[derive(Default)]
pub(crate) struct Runner {
    pub(crate) env: Option<Arc<ScriptEnv>>,
    pub(crate) loading: Option<Arc<ScriptEnv>>,
    pub(crate) call: Option<ScriptCall>,
    pub(crate) cur: Option<Arc<Fiber>>,
    pub(crate) parked: usize,
    pub(crate) repos: BTreeMap<String, RepoScript>,
    pub(crate) store: Option<ScriptStore>,
}

/// State Go keeps under `sh.mu`.
#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) off: String,
    pub(crate) problem: String,
    pub(crate) items: Vec<ScriptItem>,
    pub(crate) badges: HashMap<String, Vec<TileFlag>>,
    pub(crate) dirty: HashMap<u64, AgentRef>,
    pub(crate) kicked: bool,
    pub(crate) stamp: String,
    pub(crate) texts: BTreeMap<String, String>,
    pub(crate) changes: Vec<ScriptChange>,
    pub(crate) caused: HashMap<String, String>,
    pub(crate) sends: Vec<Instant>,
    pub(crate) notes: Vec<Instant>,
    pub(crate) starts: Vec<Instant>,
    pub(crate) waiters: HashMap<u64, Vec<Sender<()>>>,
    pub(crate) states: HashMap<u64, State>,
    pub(crate) slot_cache: Option<HashMap<String, Node>>,
    pub(crate) ignored: HashSet<String>,
    pub(crate) repo_view: Vec<RepoInfo>,
}

pub(crate) struct Inner {
    pub(crate) hub: Arc<dyn ScriptHub>,
    pub(crate) dir: Option<PathBuf>,
    work: Mutex<Option<(Sender<Job>, Receiver<Job>)>>,
    pub(crate) lk: Gate,
    pub(crate) run: Mutex<Runner>,
    pub(crate) mu: Mutex<Shared>,
    pub(crate) polling: AtomicBool,
}

/// A script file as read from disk (Go `scriptFile`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptFile {
    /// Slash-separated, relative to the state folder: `init.clj`, `scripts/x.clj`.
    pub name: String,
    pub path: PathBuf,
    pub text: String,
}

/// Go `*scriptHost`. Cheap to clone; every clone is the same host.
#[derive(Clone)]
pub struct ScriptHost {
    pub(crate) inner: Arc<Inner>,
}

impl std::fmt::Debug for ScriptHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptHost").field("dir", &self.inner.dir).finish()
    }
}

impl ScriptHost {
    /// Go `newScriptHost`: scripts live next to `state_path` ("" turns scripts off, as in demo mode).
    pub fn new(hub: Arc<dyn ScriptHub>, state_path: &str) -> ScriptHost {
        let dir = if state_path.is_empty() {
            None
        } else {
            Some(Path::new(state_path).parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")))
        };
        ScriptHost {
            inner: Arc::new(Inner {
                hub,
                dir,
                work: Mutex::new(None),
                lk: Gate::default(),
                run: Mutex::new(Runner::default()),
                mu: Mutex::new(Shared::default()),
                polling: AtomicBool::new(false),
            }),
        }
    }

    pub(crate) fn weak(&self) -> Weak<Inner> {
        Arc::downgrade(&self.inner)
    }

    pub(crate) fn from_weak(w: &Weak<Inner>) -> Option<ScriptHost> {
        w.upgrade().map(|inner| ScriptHost { inner })
    }

    pub fn hub(&self) -> &Arc<dyn ScriptHub> {
        &self.inner.hub
    }

    /// The state folder scripts live in, if scripts can run at all.
    pub fn dir(&self) -> Option<&Path> {
        self.inner.dir.as_deref()
    }

    /// Go `sh.work != nil`: the runner is started.
    pub fn running(&self) -> bool {
        self.inner.work.lock().is_some()
    }

    // ------------------------------------------------------------ runner

    /// Go `start`: start the runner and load the scripts.
    pub fn start(&self) {
        if self.inner.dir.is_none() {
            return;
        }
        {
            let mut w = self.inner.work.lock();
            if w.is_some() {
                return;
            }
            *w = Some(bounded(512));
        }
        self.spawn_loop();
        let sh = self.clone();
        self.post(move || {
            let _ = sh.reload("start");
        });
    }

    fn spawn_loop(&self) {
        let Some(rx) = self.inner.work.lock().as_ref().map(|(_, rx)| rx.clone()) else {
            return;
        };
        let weak = self.weak();
        std::thread::Builder::new()
            .name("sb-scripts".into())
            .spawn(move || run_loop(weak, rx))
            .expect("spawn the script runner");
    }

    /// Go `post`: queue a job for the runner; false when it is off or the queue is full.
    pub fn post(&self, f: impl FnOnce() + Send + 'static) -> bool {
        let Some(tx) = self.inner.work.lock().as_ref().map(|(tx, _)| tx.clone()) else {
            return false;
        };
        match tx.try_send(Box::new(f)) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                log::warn!("scripts: the queue is full; dropped a call");
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Go `scriptWaitIn`: run `f` on the runner and wait up to `d` for its answer.
    pub fn wait_in<T: Send + 'static>(&self, d: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let (tx, rx) = bounded(1);
        if !self.post(move || {
            let _ = tx.send(f());
        }) {
            return None;
        }
        rx.recv_timeout(d).ok()
    }

    /// Go `scriptWaitFor`: [`ScriptHost::wait_in`] with the standard two seconds.
    pub fn wait_for<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        self.wait_in(SCRIPT_WAIT, f)
    }

    /// Go `onRunner`: run `f` on the runner (or right here when it is not started).
    pub fn on_runner<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        if !self.running() {
            return Some(f());
        }
        self.wait_for(f)
    }

    /// Go `park`: wait without holding the runner. Only handlers, commands, keys and timers may.
    pub(crate) fn park(
        &self,
        env: &Arc<ScriptEnv>,
        interp: &mut Interp,
        wait: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let (fb, call) = {
            let run = self.inner.run.lock();
            (run.cur.clone(), run.call.clone())
        };
        let (Some(fb), Some(call)) = (fb, call.filter(|c| c.can_wait)) else {
            return Err("sb/await works only in event handlers, commands, keys and timers".to_string());
        };
        {
            let mut run = self.inner.run.lock();
            if run.parked >= SCRIPT_MAX_PARKED {
                return Err(format!(
                    "{} handlers are already waiting; the limit is {SCRIPT_MAX_PARKED}",
                    run.parked
                ));
            }
            run.parked += 1;
        }
        if !fb.handed.swap(true, Ordering::SeqCst) {
            self.spawn_loop();
        }
        let st = interp.suspend();
        let live = std::mem::take(interp);
        env.put(Box::new(live));
        self.inner.run.lock().cur = None;
        self.inner.lk.unlock();
        let res = wait();
        self.inner.lk.lock();
        {
            let mut run = self.inner.run.lock();
            run.cur = Some(fb);
            run.call = Some(call);
        }
        if let Some(live) = env.take() {
            *interp = *live;
        }
        interp.resume(st);
        self.inner.run.lock().parked -= 1;
        res
    }

    // ------------------------------------------------------------ crash guard

    /// Go `h.bootScripts(skip)`: start scripts unless Shift was held or they crashed twice at startup.
    pub fn boot_scripts(&self, skip: bool) {
        if self.inner.dir.is_none() {
            return;
        }
        let (files, _, _) = self.read_files();
        let (mut off, mut starts) = self.inner.hub.script_boot();
        let mut note = String::new();
        if skip {
            note = SCRIPTS_SKIPPED_NOTE.to_string();
        } else if files.is_empty() {
            starts = 0;
        } else if off {
            note = SCRIPTS_OFF_NOTE.to_string();
        } else if starts >= STARTS_TO_DROP {
            off = true;
            starts = 0;
            note = SCRIPTS_OFF_NOTE.to_string();
        } else {
            starts += 1;
        }
        self.inner.mu.lock().off = note.clone();
        self.inner.hub.set_script_boot(off, starts);
        if note.is_empty() {
            self.start();
        }
    }

    /// Go `h.scriptsStarted`: Switchboard stayed up, so the crash counter resets.
    pub fn scripts_started(&self) {
        let (off, was) = self.inner.hub.script_boot();
        if was != 0 {
            self.inner.hub.set_script_boot(off, 0);
        }
    }

    /// Go `turnOn`: the user pressed Reload.
    pub fn turn_on(&self) {
        if self.inner.dir.is_none() {
            return;
        }
        self.inner.hub.set_script_boot(false, 0);
        self.inner.mu.lock().off.clear();
        if !self.running() {
            self.start();
            return;
        }
        let sh = self.clone();
        self.post(move || {
            let _ = sh.reload("user");
        });
    }

    // ------------------------------------------------------------ files

    /// Go `readFiles`: `init.clj` then `scripts/*.clj` by name, with a stamp of sizes and times.
    pub fn read_files(&self) -> (Vec<ScriptFile>, String, Result<(), String>) {
        let Some(dir) = self.inner.dir.clone() else {
            return (Vec::new(), String::new(), Ok(()));
        };
        let mut names: Vec<String> = Vec::new();
        if dir.join(SCRIPT_INIT).metadata().is_ok() {
            names.push(SCRIPT_INIT.to_string());
        }
        let mut more: Vec<String> = std::fs::read_dir(dir.join(SCRIPT_DIR))
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| n.ends_with(".clj"))
                    .collect()
            })
            .unwrap_or_default();
        more.sort();
        names.extend(more.into_iter().map(|n| format!("{SCRIPT_DIR}/{n}")));
        if names.len() > SCRIPT_MAX_FILES {
            return (
                Vec::new(),
                String::new(),
                Err(format!("there are {} script files; the limit is {SCRIPT_MAX_FILES}", names.len())),
            );
        }
        let mut files = Vec::new();
        let mut stamp = String::new();
        for name in names {
            let path = dir.join(&name);
            let Ok(st) = std::fs::metadata(&path) else {
                continue;
            };
            let mtime = st.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
            stamp.push_str(&format!("{name}|{}|{mtime};", st.len()));
            if st.len() as usize > SCRIPT_MAX_BYTES {
                return (Vec::new(), stamp, Err(format!("{name} is {} bytes; the limit is {SCRIPT_MAX_BYTES}", st.len())));
            }
            match std::fs::read(&path) {
                Ok(b) => files.push(ScriptFile { name, path, text: String::from_utf8_lossy(&b).to_string() }),
                Err(e) => return (Vec::new(), stamp, Err(e.to_string())),
            }
        }
        (files, stamp, Ok(()))
    }

    /// Go `poll`: reload when a file changed on disk.
    pub fn poll(&self) {
        if !self.running() {
            return;
        }
        let sh = self.clone();
        self.post(move || {
            let (_, stamp, _) = sh.read_files();
            let same = stamp == sh.inner.mu.lock().stamp;
            if !same {
                let _ = sh.reload("disk");
            }
        });
    }

    /// Go `reload`: load every file; on any error keep what was running and show a banner.
    pub fn reload(&self, why: &str) -> Result<(), String> {
        let (files, stamp, read) = self.read_files();
        let off = {
            let mut mu = self.inner.mu.lock();
            mu.stamp = stamp;
            mu.off.clone()
        };
        if !off.is_empty() {
            return Err(off);
        }
        let (env, errs) = match read {
            Ok(()) => self.load(&files),
            Err(e) => (None, vec![e]),
        };
        if !errs.is_empty() {
            let all = errs.join("; ");
            self.set_problem(&format!("A script has an error, so the last working version is still running. {all}"));
            return Err(all);
        }
        let texts: BTreeMap<String, String> = files.iter().map(|f| (f.name.clone(), f.text.clone())).collect();
        let changed = {
            let mut mu = self.inner.mu.lock();
            let mut changed = Vec::new();
            for name in union_keys(&mu.texts, &texts) {
                let old = mu.texts.get(&name).cloned().unwrap_or_default();
                let new = texts.get(&name).cloned().unwrap_or_default();
                if old != new {
                    changed.push(ScriptChange { name, old, new });
                }
            }
            mu.texts = texts;
            if why == "disk" && !changed.is_empty() {
                mu.changes = changed.clone();
            }
            changed
        };
        self.swap(env);
        if why == "disk" && !changed.is_empty() {
            let names: Vec<String> = changed.iter().map(|c| c.name.clone()).collect();
            let text = format!(
                "{} changed outside Switchboard and was reloaded. See what changed in Settings, Scripts.",
                names.join(" and ")
            );
            if let Some(v) = self.inner.hub.main_view() {
                v.toast(&text);
            }
        }
        Ok(())
    }

    /// Go `load`: load files into a fresh environment off screen and dry-run what they registered.
    pub fn load(&self, files: &[ScriptFile]) -> (Option<Arc<ScriptEnv>>, Vec<String>) {
        let env = self.new_env(None);
        {
            let mut run = self.inner.run.lock();
            run.loading = Some(env.clone());
            run.call = Some(ScriptCall { dry: true, ..Default::default() });
        }
        let done = |sh: &ScriptHost| {
            let mut run = sh.inner.run.lock();
            run.loading = None;
            run.call = None;
        };
        for f in files {
            if let Some(c) = self.inner.run.lock().call.as_mut() {
                c.file = f.name.clone();
            }
            if let Err(e) = self.load_text(&env, BUDGET_LOAD, &f.name, &f.text) {
                done(self);
                return (None, vec![e]);
            }
        }
        self.inner.run.lock().loading = None;
        let errs = self.dry_run(&env);
        done(self);
        (Some(env), errs)
    }

    /// Run `Interp::load` in `env` under `b`.
    pub(crate) fn load_text(&self, env: &Arc<ScriptEnv>, b: Budget, name: &str, text: &str) -> Result<(), String> {
        let mut interp = env.take().ok_or_else(|| "the scripts are busy".to_string())?;
        interp.set_budget(b.steps, b.time);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| interp.load(name, text)));
        env.put(interp);
        match r {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err(format!("{name}: the script crashed the interpreter")),
        }
    }

    /// A fresh environment with every `sb/` function installed.
    pub(crate) fn new_env(&self, repo: Option<RepoScope>) -> Arc<ScriptEnv> {
        let env = ScriptEnv::new(repo);
        let mut interp = Box::new(Interp::new());
        crate::builtins::install(self, &env, &mut interp);
        env.put(interp);
        env
    }

    /// Go `dryRun`: run badges, slots and `:start-session` filters once without effects.
    pub(crate) fn dry_run(&self, env: &Arc<ScriptEnv>) -> Vec<String> {
        let mut errs = Vec::new();
        let agents: Vec<AgentRef> = self
            .inner
            .hub
            .agents()
            .into_iter()
            .filter(|a| env.repo.as_ref().map(|r| r.owns(&a.meta())).unwrap_or(true))
            .collect();
        for r in env.all("badge", "") {
            for a in &agents {
                if let Err(e) = self.badge_of(env, &r, a, true) {
                    errs.push(format!("badge :{} for {}: {e}", r.name, a.meta().title));
                    break;
                }
            }
        }
        let slots = env.all("slot", "");
        if !slots.is_empty() {
            let data = self.inner.hub.ui_data();
            let rows: Vec<serde_json::Value> =
                data.get("sessions").and_then(|v| sb_uiscript::items(v)).map(|s| s.to_vec()).unwrap_or_default();
            for r in slots {
                if !sb_uiscript::SESSION_SLOTS.get(r.name.as_str()).copied().unwrap_or(false) {
                    if let Some(e) = self.render_slot(Some(env), &r.name, &data, None, true).err {
                        errs.push(e);
                    }
                    continue;
                }
                for row in &rows {
                    if let Some(e) = self.render_slot(Some(env), &r.name, &data, Some(row), true).err {
                        errs.push(e);
                        break;
                    }
                }
            }
        }
        let req = crate::start::StartReq {
            title: "Dry run".into(),
            folder: self.inner.hub.settings().last_cwd,
            prompt: "Dry run".into(),
            by: "dispatcher".into(),
            ..Default::default()
        };
        for r in env.all("before", "start-session") {
            if let Err(e) = self.run_filter(env, &r, &req, true) {
                errs.push(e);
            }
        }
        errs
    }

    /// Go `swap`: the new environment replaces the running one.
    pub(crate) fn swap(&self, env: Option<Arc<ScriptEnv>>) {
        let old = self.inner.run.lock().env.take();
        if let Some(old) = old {
            stop_timers(&old);
        }
        self.inner.run.lock().env = env.clone();
        if let Some(env) = &env {
            self.start_timers(env);
        }
        self.inner.mu.lock().problem.clear();
        self.publish();
    }

    /// The running environment (Go `sh.env`).
    pub fn env(&self) -> Option<Arc<ScriptEnv>> {
        self.inner.run.lock().env.clone()
    }

    /// Go `publish`: tell the menu, the badges and every window what is registered now.
    pub(crate) fn publish(&self) {
        let muted = self.inner.hub.settings().scripts_muted;
        let mut items = Vec::new();
        for e in self.all_envs() {
            for r in e.regs() {
                if muted.contains(&r.mute_key()) {
                    r.set_off(true);
                }
                items.push(r.item());
            }
        }
        self.publish_repos();
        let agents = self.inner.hub.agents();
        {
            let mut mu = self.inner.mu.lock();
            mu.items = items;
            mu.slot_cache = None;
            mu.badges.clear();
            for a in agents {
                mu.dirty.insert(a.uid, a);
            }
        }
        self.run_badges();
        for v in self.inner.hub.views() {
            v.scripts_changed();
        }
    }

    /// Go `setProblem`: show a banner (and log it).
    pub fn set_problem(&self, text: &str) {
        log::warn!("scripts: {text}");
        self.inner.mu.lock().problem = text.to_string();
        for v in self.inner.hub.views() {
            v.draw_bar();
        }
    }

    /// Go `banner`: why scripts are off, or the last problem.
    pub fn banner(&self) -> String {
        let mu = self.inner.mu.lock();
        if !mu.off.is_empty() {
            return mu.off.clone();
        }
        mu.problem.clone()
    }

    /// Go `menu`: everything registered, for the palette and key bindings.
    pub fn menu(&self) -> Vec<ScriptItem> {
        self.inner.mu.lock().items.clone()
    }

    /// Go `lastChanges`: the files that last changed on disk.
    pub fn last_changes(&self) -> Vec<ScriptChange> {
        self.inner.mu.lock().changes.clone()
    }

    /// Go `fileCount`.
    pub fn file_count(&self) -> usize {
        self.inner.mu.lock().texts.len()
    }

    /// Go `has`: something of this kind and name is registered.
    pub fn has(&self, kind: &str, name: &str) -> bool {
        if !self.running() {
            return false;
        }
        self.inner.mu.lock().items.iter().any(|it| it.kind == kind && it.name == name)
    }

    /// Go `fileExists`.
    pub fn file_exists(&self, name: &str) -> bool {
        let Some(dir) = self.inner.dir.as_ref() else {
            return false;
        };
        match std::fs::metadata(dir.join(name)) {
            Ok(_) => true,
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        }
    }

    // ------------------------------------------------------------ calls

    /// Go `sh.call` right now.
    pub(crate) fn call(&self) -> Option<ScriptCall> {
        self.inner.run.lock().call.clone()
    }

    /// Go `dry`: no call, or a load or dry run.
    pub(crate) fn dry(&self) -> bool {
        self.inner.run.lock().call.as_ref().map(|c| c.dry).unwrap_or(true)
    }

    /// Go `callFile`.
    pub(crate) fn call_file(&self) -> String {
        match self.inner.run.lock().call.as_ref() {
            Some(c) if !c.file.is_empty() => c.file.clone(),
            _ => SCRIPT_INIT.to_string(),
        }
    }

    /// Go `invoke`: call a registration's function under a budget.
    pub fn invoke(
        &self,
        env: &Arc<ScriptEnv>,
        r: &Arc<ScriptReg>,
        b: Budget,
        mut call: ScriptCall,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        if r.off() {
            return Err(format!("{} at {} is switched off until the scripts reload", r.describe(), r.where_()));
        }
        call.file = r.pos.file.to_string();
        self.inner.run.lock().call = Some(call);
        let res = match env.take() {
            None => Err(None),
            Some(mut interp) => {
                interp.set_budget(b.steps, b.time);
                r.stats.lock().runs += 1;
                let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| interp.apply(&r.fun, args)));
                env.put(interp);
                match out {
                    Ok(Ok(v)) => Ok(v),
                    Ok(Err(e)) => Err(Some(e)),
                    Err(_) => Err(None),
                }
            }
        };
        self.inner.run.lock().call = None;
        match res {
            Ok(v) => Ok(v),
            Err(e) => {
                let msg = match &e {
                    Some(e) => e.to_string(),
                    None => "the script crashed the interpreter".to_string(),
                };
                r.stats.lock().last_err = msg.clone();
                let trace = e.as_ref().map(script_trace).unwrap_or_else(|| msg.clone());
                log::warn!("scripts: {} at {}: {trace}", r.describe(), r.where_());
                Err(msg)
            }
        }
    }

    /// Go `hookFailed`: three failures in a row switch a hook off until the scripts reload.
    pub(crate) fn hook_failed(&self, r: &ScriptReg, err: Option<&str>) {
        let Some(err) = err else {
            r.stats.lock().fails = 0;
            return;
        };
        let note = {
            let mut st = r.stats.lock();
            st.fails += 1;
            if st.fails >= SCRIPT_FAILS_OFF && !st.off {
                st.off = true;
                Some(st.fails)
            } else {
                None
            }
        };
        if let Some(n) = note {
            self.set_problem(&format!("{} failed {n} times, so it's paused until you reload. {err}", r.human()));
        }
    }

    // ------------------------------------------------------------ the user's own runs

    /// Go `runGesture`: the user ran a command or pressed a key.
    pub fn run_gesture(&self, v: Arc<dyn ScriptView>, kind: &str, name: &str, given: Vec<String>, target: Option<AgentRef>) {
        let sh = self.clone();
        let (kind, name) = (kind.to_string(), name.to_string());
        self.post(move || {
            let Some((env, r)) = sh.find_reg(&kind, &name) else {
                return;
            };
            let args = given.into_iter().map(Value::from).collect();
            let call = ScriptCall { gesture: true, can_wait: true, view: Some(v.clone()), target, ..Default::default() };
            if let Err(e) = sh.invoke(&env, &r, BUDGET_HANDLER, call, args) {
                v.toast(&format!("{} failed: {e}", r.describe()));
            }
        });
    }

    /// Go `promptNote`: what the dispatcher's prompt says about loaded scripts.
    pub fn prompt_note(&self) -> String {
        let items = self.menu();
        if items.is_empty() {
            return String::new();
        }
        let parts: Vec<String> = items.iter().map(|it| format!("{} ({})", it.describe(), it.where_)).collect();
        format!(
            "\nThe user's scripts are loaded with: {}. A before :start-session script can change the operator, host, account, goal and title of a session you start, or refuse it.",
            parts.join("; ")
        )
    }

    /// Go `eval`: the Settings eval box. Returns the printed result and whether it worked.
    pub fn eval(&self, src: &str, v: Option<Arc<dyn ScriptView>>, target: Option<AgentRef>) -> (String, bool) {
        if !self.running() {
            return ("Scripts are off. Press Reload to turn them on.".to_string(), false);
        }
        let sh = self.clone();
        let src = src.to_string();
        let out = self.wait_for(move || {
            let env = match sh.env() {
                Some(e) => e,
                None => {
                    let e = sh.new_env(None);
                    sh.inner.run.lock().env = Some(e.clone());
                    e
                }
            };
            sh.inner.run.lock().call =
                Some(ScriptCall { gesture: true, view: v, target, file: "eval".into(), ..Default::default() });
            let res = match env.take() {
                None => Err("the scripts are busy".to_string()),
                Some(mut interp) => {
                    interp.set_budget(BUDGET_HANDLER.steps, BUDGET_HANDLER.time);
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| interp.eval_string("line", &src)));
                    env.put(interp);
                    match r {
                        Ok(r) => r.map_err(|e| e.to_string()),
                        Err(_) => Err("the script crashed the interpreter".to_string()),
                    }
                }
            };
            sh.inner.run.lock().call = None;
            match res {
                Ok(v) => (crate::util::clip(&sb_lisp::pr(&v), 4000), true),
                Err(e) => (e, false),
            }
        });
        out.unwrap_or_else(|| ("Scripts are busy. Try again in a moment.".to_string(), false))
    }

    /// Go `target`: the session a gesture ran on, else the main window's selection.
    pub(crate) fn target(&self) -> Option<AgentRef> {
        if let Some(c) = self.call() {
            if c.gesture {
                return c.target;
            }
        }
        self.inner.hub.main_view()?.target()
    }

    /// Go `actView`: the window a gesture came from, else the main window.
    pub(crate) fn act_view(&self) -> Option<Arc<dyn ScriptView>> {
        if let Some(v) = self.call().and_then(|c| c.view) {
            return Some(v);
        }
        self.inner.hub.main_view()
    }

    // ------------------------------------------------------------ timers

    /// Go `startTimers`: one ticker per `sb/every`.
    pub(crate) fn start_timers(&self, env: &Arc<ScriptEnv>) {
        let (tx, rx) = bounded::<()>(0);
        *env.stop.lock() = Some(tx);
        for r in env.all("every", "") {
            let Ok(nanos) = crate::util::parse_go_duration(&r.name) else {
                continue;
            };
            let d = Duration::from_nanos(nanos.max(1) as u64);
            let (weak, env_w, rx) = (self.weak(), Arc::downgrade(env), rx.clone());
            std::thread::spawn(move || {
                let tick = crossbeam_channel::tick(d);
                loop {
                    crossbeam_channel::select! {
                        recv(rx) -> _ => return,
                        recv(tick) -> _ => {
                            let (Some(sh), Some(env)) = (ScriptHost::from_weak(&weak), env_w.upgrade()) else { return };
                            let r = r.clone();
                            let sh2 = sh.clone();
                            sh.post(move || {
                                if !sh2.env().map(|e| Arc::ptr_eq(&e, &env)).unwrap_or(false) {
                                    return;
                                }
                                let res = sh2.invoke(&env, &r, BUDGET_HANDLER, ScriptCall { can_wait: true, ..Default::default() }, vec![]);
                                sh2.hook_failed(&r, res.err().as_deref());
                            });
                        }
                    }
                }
            });
        }
    }

    // ------------------------------------------------------------ envs

    /// Go `repoEnvs`: loaded repo environments by key.
    pub(crate) fn repo_envs(&self) -> Vec<Arc<ScriptEnv>> {
        self.inner.run.lock().repos.values().filter_map(|rs| rs.env.clone()).collect()
    }

    /// Go `envsFor`: the user's environment, then the repo environments that own `m` (all for None).
    pub(crate) fn envs_for(&self, m: Option<&sb_core::Meta>) -> Vec<Arc<ScriptEnv>> {
        let mut out = Vec::new();
        if let Some(e) = self.env() {
            out.push(e);
        }
        for e in self.repo_envs() {
            if m.is_none() || e.repo.as_ref().map(|r| r.owns(m.unwrap())).unwrap_or(false) {
                out.push(e);
            }
        }
        out
    }

    /// Go `allEnvs`.
    pub(crate) fn all_envs(&self) -> Vec<Arc<ScriptEnv>> {
        self.envs_for(None)
    }

    /// Go `findReg`.
    pub(crate) fn find_reg(&self, kind: &str, name: &str) -> Option<(Arc<ScriptEnv>, Arc<ScriptReg>)> {
        self.all_envs().into_iter().find_map(|e| e.find(kind, name).map(|r| (e, r)))
    }
}

/// Go `stopTimers`.
pub(crate) fn stop_timers(env: &ScriptEnv) {
    env.stop.lock().take();
}

fn run_loop(weak: Weak<Inner>, rx: Receiver<Job>) {
    for f in rx.iter() {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        inner.lk.lock();
        let fb = Arc::new(Fiber::default());
        inner.run.lock().cur = Some(fb.clone());
        if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
            let msg = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            log::error!("scripts: panic: {msg}");
        }
        inner.run.lock().cur = None;
        inner.lk.unlock();
        drop(inner);
        if fb.handed.load(Ordering::SeqCst) {
            return;
        }
    }
}

/// Go `scriptTrace`: the error with the call chain.
pub(crate) fn script_trace(err: &sb_lisp::Error) -> String {
    let Some(le) = err.as_lisp() else {
        return err.to_string();
    };
    if le.trace.is_empty() {
        return err.to_string();
    }
    let mut b = err.to_string();
    for p in &le.trace {
        b.push_str(&format!("\n  called from {p}"));
    }
    b
}

/// Go `scriptWait` as Go prints it.
pub(crate) fn script_wait_text() -> String {
    go_duration(SCRIPT_WAIT)
}
