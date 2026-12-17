//! Hub-level host management (port of `hosts.go`): the [`Hosts`] service that owns the host
//! registry, applies `Settings::hosts`, follows connection state, and reports host rows.
//!
//! Hub state Go keeps on `*Hub` (`hostConfs`, `hostQueue`, `hostDown`, `dropped`,
//! `cleanups`, `reports`, `hostRetry`, `applyMu`) lives in `sb_core::HubInner` / `Hub` and is
//! used directly; [`Hosts`] keeps only a `Weak<Hub>` plus the registry.

use crate::interfaces::{HostFactory, HostServices};
use crate::path::{clean_local, go_rel, real_path};
use crate::registry::{FailedHost, HostRegistry};
use parking_lot::Mutex;
use sb_core::accounts;
use sb_core::signal::Timer;
use sb_core::time::GoTime;
use sb_core::types::{Account, HostConfig, Meta, Settings, State as AgentState, DEFAULT_HOST_CAP, HERE};
use sb_core::usage::{limit_row, login_row};
use sb_core::{Agent, Hub};
use sb_hosts::{expand_home, output, Cmd, Ctx, Host, HostError, State};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

pub use sb_core::accounts::{check_account, DEFAULT_ACCOUNT};

/// Go `hostd.IdleKill`: how long the helper keeps a quiet process by default.
pub const HELPER_IDLE_KILL: Duration = Duration::from_secs(24 * 60 * 60);

/// Go `dropNote`.
pub const DROP_NOTE: &str = "[switchboard] The connection to the machine you run on dropped in the middle of your turn, so that turn stopped. Check where things stand and carry on where you left off.";

/// Go `dropBackgroundNote`.
pub const DROP_BACKGROUND_NOTE: &str = "[switchboard] The connection to the machine you run on dropped while your background agents or commands were running, so they stopped and will not report back. Check where things stand and start again whatever still needs doing.";

/// Go `hereTitle`: "This Mac" / "This PC" / "This computer".
pub fn here_title() -> String {
    let mut c = HERE.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Timings of [`Hosts`]; the defaults are Go's.
#[derive(Clone, Copy, Debug)]
pub struct HostsConfig {
    /// Go `retryDelay` (hostqueue.go): how long a cleanup that hit a dropped link waits.
    pub retry_delay: Duration,
    /// Go `retryHostsSoon`'s `time.Minute`: how long until a failed host set-up is retried.
    pub host_retry_delay: Duration,
    /// Go `wakeIdle`'s three minutes.
    pub wake_timeout: Duration,
}

impl Default for HostsConfig {
    fn default() -> Self {
        HostsConfig {
            retry_delay: Duration::from_secs(30),
            host_retry_delay: Duration::from_secs(60),
            wake_timeout: Duration::from_secs(3 * 60),
        }
    }
}

/// The hub's host service. Install with `hub.install_hosts(hosts.clone())`; it implements
/// `sb_core::traits::HostsHub`.
pub struct Hosts {
    pub(crate) hub: Weak<Hub>,
    pub(crate) me: Weak<Hosts>,
    /// Go's package-level `hosts`.
    pub registry: Arc<HostRegistry>,
    pub(crate) factory: Arc<dyn HostFactory>,
    pub(crate) services: Arc<dyn HostServices>,
    pub(crate) config: HostsConfig,
    /// Go `binCache` (place.go), keyed by host, env and name.
    which_cache: Mutex<HashMap<String, (String, Instant)>>,
}

impl Hosts {
    /// A host service for `hub` with `local` registered as this machine ("").
    pub fn new(hub: &Arc<Hub>, local: Arc<dyn Host>, factory: Arc<dyn HostFactory>, services: Arc<dyn HostServices>) -> Arc<Hosts> {
        Hosts::with_config(hub, local, factory, services, HostsConfig::default())
    }

    pub fn with_config(
        hub: &Arc<Hub>,
        local: Arc<dyn Host>,
        factory: Arc<dyn HostFactory>,
        services: Arc<dyn HostServices>,
        config: HostsConfig,
    ) -> Arc<Hosts> {
        Arc::new_cyclic(|me| Hosts {
            hub: Arc::downgrade(hub),
            me: me.clone(),
            registry: Arc::new(HostRegistry::new(local)),
            factory,
            services,
            config,
            which_cache: Mutex::new(HashMap::new()),
        })
    }

    /// Build the service and install it on `hub` (`Hub::install_hosts`).
    pub fn install(hub: &Arc<Hub>, local: Arc<dyn Host>, factory: Arc<dyn HostFactory>, services: Arc<dyn HostServices>) -> Arc<Hosts> {
        let h = Hosts::new(hub, local, factory, services);
        hub.install_hosts(h.clone());
        h
    }

    pub fn hub(&self) -> Option<Arc<Hub>> {
        self.hub.upgrade()
    }

    pub(crate) fn hub_or_err(&self) -> anyhow::Result<Arc<Hub>> {
        self.hub().ok_or_else(|| anyhow::anyhow!("Switchboard is quitting"))
    }

    pub(crate) fn arc(&self) -> Arc<Hosts> {
        self.me.upgrade().expect("Hosts is used through its Arc")
    }

    pub fn services(&self) -> &Arc<dyn HostServices> {
        &self.services
    }

    fn settings(&self) -> Settings {
        self.hub().map(|h| h.settings()).unwrap_or_default()
    }

    fn demo(&self) -> bool {
        self.hub().is_some_and(|h| h.demo.load(Ordering::SeqCst))
    }

    // ------------------------------------------------------------ lookups

    /// Go `h.hostFor(name)` / `hosts.get(name)`.
    pub fn host_for(&self, name: &str) -> Arc<dyn Host> {
        self.registry.get(name)
    }

    /// Go `hostState(name)`: this machine (and a demo run) is always connected.
    pub fn host_state(&self, name: &str) -> State {
        if name.is_empty() || self.demo() {
            return State::Connected;
        }
        self.registry.get(name).state()
    }

    /// Go `suspended(name)` (presets.go).
    pub fn suspended(&self, name: &str) -> bool {
        let h = self.registry.get(name);
        h.suspended() || h.as_hostd().is_some_and(|x| x.suspended())
    }

    /// Go `h.wakeIdle(name)` (presets.go): resume a host closed for being idle and wait
    /// until it connects.
    pub fn wake_idle(&self, name: &str) -> anyhow::Result<()> {
        let h = self.registry.get(name);
        if let Some(x) = h.as_hostd() {
            if x.suspended() {
                x.resume();
            } else {
                return Ok(());
            }
        } else if h.suspended() {
            h.resume();
        } else {
            return Ok(());
        }
        let ctx = Ctx::background().with_timeout(self.config.wake_timeout);
        wait_connected(&ctx, self.registry.get(name).as_ref())
    }

    /// Go `h.hostReady(on)` (place.go): the host exists, is awake and connected.
    pub fn host_ready(&self, on: &str) -> anyhow::Result<()> {
        if on.is_empty() {
            return Ok(());
        }
        if self.settings().host(on).is_none() {
            anyhow::bail!("there is no host named {}; list_hosts shows the hosts", sb_core::style::go_quote(on));
        }
        if let Err(e) = self.wake_idle(on) {
            anyhow::bail!("host {on}: {e}");
        }
        let hh = self.registry.get(on);
        if hh.state() != State::Connected {
            let mut why = "it is unreachable".to_string();
            let last = hh.last_error();
            if !last.is_empty() {
                why += &format!(": {last}");
            }
            anyhow::bail!("host {on}: {why}");
        }
        Ok(())
    }

    /// Go `hostReal(on, p)` (place.go).
    pub fn host_real(&self, on: &str, p: &str) -> Option<String> {
        let ctx = Ctx::background().with_timeout(Duration::from_secs(30));
        self.registry.get(on).real_path(&ctx, p).ok().filter(|r| !r.is_empty())
    }

    /// Go `whichOn(on, env, name)` (place.go): where `name` is on host `on` ("" when it is
    /// not installed), cached for a minute.
    pub fn which_on(&self, on: &str, env: &[String], name: &str) -> anyhow::Result<String> {
        let key = format!("{on}\x00{}\x00{name}", env.join("\x00"));
        if let Some((p, at)) = self.which_cache.lock().get(&key) {
            if at.elapsed() < Duration::from_secs(60) {
                return Ok(p.clone());
            }
        }
        let ctx = Ctx::background().with_timeout(Duration::from_secs(20));
        let script = if name == "claude" {
            r#"command -v claude || { [ -x "$HOME/.local/bin/claude" ] && echo "$HOME/.local/bin/claude"; }"#
        } else {
            r#"command -v "$1""#
        };
        let argv = ["sh", "-c", script, "sh", name].map(String::from).to_vec();
        let path = match output(&ctx, self.registry.get(on).as_ref(), Cmd { argv, env: env.to_vec(), ..Default::default() }) {
            Ok(out) => String::from_utf8_lossy(&out).trim().to_string(),
            Err(HostError::Exit(_)) => String::new(),
            Err(e) => return Err(e.into()),
        };
        self.which_cache.lock().insert(key, (path.clone(), Instant::now()));
        Ok(path)
    }

    /// Go `h.binFor(on, name)`: the binary to run for `name` on host `on`.
    pub fn bin_for(&self, on: &str, name: &str) -> String {
        if on.is_empty() {
            let bins: HashMap<String, String> = self.hub().map(|h| h.bins.clone().into_iter().collect()).unwrap_or_default();
            return sb_core::providers::resolve_bin(&bins, name);
        }
        if name == "claude" {
            if let Ok(p) = self.which_on(on, &[], name) {
                if p.ends_with("/.local/bin/claude") {
                    return p;
                }
            }
        }
        name.to_string()
    }

    /// Go `remoteHome(on, dir)`: expand a leading `~` with the host's home folder.
    pub fn remote_home(&self, on: &str, dir: &str) -> String {
        if on.is_empty() {
            return sb_core::place::expand_home(dir);
        }
        if !dir.starts_with('~') {
            return dir.to_string();
        }
        let ctx = Ctx::background().with_timeout(Duration::from_secs(20));
        match self.registry.get(on).info(&ctx) {
            Ok(info) => expand_home(&info, dir),
            Err(_) => dir.to_string(),
        }
    }

    /// Go `shortPathOn(on, p)`: `~` for the host's home, and only the last three folders of
    /// a long path.
    pub fn short_path_on(&self, on: &str, p: &str) -> String {
        if on.is_empty() {
            return short_path(p);
        }
        let mut p = p.to_string();
        let hh = self.registry.get(on);
        if hh.state() == State::Connected {
            let ctx = Ctx::background().with_timeout(Duration::from_secs(1));
            if let Ok(info) = hh.info(&ctx) {
                if !info.home.is_empty() && (p == info.home || p.starts_with(&format!("{}/", info.home))) {
                    p = format!("~{}", &p[info.home.len()..]);
                }
            }
        }
        let parts: Vec<&str> = p.split('/').collect();
        if parts.len() > 4 {
            p = format!("…/{}", parts[parts.len() - 3..].join("/"));
        }
        p
    }

    // ------------------------------------------------------------ accounts

    /// Go `Settings.accountEnv(on, name)`: the account's variables as sorted `K=V`, with
    /// `~` values expanded on the host.
    pub fn account_env(&self, s: &Settings, on: &str, name: &str) -> Vec<String> {
        s.account_env_with(on, name, |on, v| self.remote_home(on, v))
    }

    /// Go `h.sessionEnv(m)`.
    pub fn session_env(&self, m: &Meta) -> Vec<String> {
        self.account_env(&self.settings(), &m.host, &m.account)
    }

    /// Go `hostLoginVar(on, key)` (claude.go): `key` in the host's login environment.
    pub fn host_login_var(&self, on: &str, key: &str) -> String {
        let ctx = Ctx::background().with_timeout(Duration::from_secs(20));
        let Ok(info) = self.registry.get(on).info(&ctx) else { return String::new() };
        let prefix = format!("{key}=");
        info.env.iter().find_map(|kv| kv.strip_prefix(&prefix).map(str::to_string)).unwrap_or_default()
    }

    /// Go `claudeConfigDir(h, m)` (claude.go): Claude's folder for a session: its account's
    /// `CLAUDE_CONFIG_DIR`, else the host login's, else `~/.claude`.
    pub fn claude_config_dir(&self, m: &Meta) -> String {
        for kv in self.session_env(m) {
            if let Some(v) = kv.strip_prefix("CLAUDE_CONFIG_DIR=").filter(|v| !v.is_empty()) {
                return self.remote_home(&m.host, v);
            }
        }
        if m.host.is_empty() {
            if let Some(d) = std::env::var("CLAUDE_CONFIG_DIR").ok().filter(|d| !d.is_empty()) {
                return sb_core::place::expand_home(&d);
            }
            let home = sb_core::place::home_dir();
            return std::path::Path::new(&home).join(".claude").to_string_lossy().into_owned();
        }
        let d = self.host_login_var(&m.host, "CLAUDE_CONFIG_DIR");
        if !d.is_empty() {
            return self.remote_home(&m.host, &d);
        }
        self.remote_home(&m.host, "~/.claude")
    }

    // ------------------------------------------------------------ applying settings

    /// Go `h.applyHosts()`: bring the registry in line with `Settings::hosts`. Hosts whose
    /// connection fields are unchanged are only re-tuned; others are rebuilt.
    pub fn apply_hosts(&self) {
        let Some(hub) = self.hub() else { return };
        let _apply = hub.apply_mu.lock();
        let want: BTreeMap<String, HostConfig> = hub.settings().hosts.into_iter().map(|c| (c.name.clone(), c)).collect();
        let have = hub.mu.lock().host_confs.replace(want.clone()).unwrap_or_default();
        for name in have.keys() {
            if !want.contains_key(name) {
                self.registry.drop_host(name);
            }
        }
        for (name, c) in &want {
            if have.get(name).is_some_and(|old| same_connection(c, old)) {
                tune_host(&self.registry, c);
                continue;
            }
            let hh = match self.make_host(c) {
                Ok(hh) => hh,
                Err(e) => {
                    self.services.log(&format!("host {name}: {e}"));
                    if let Some(confs) = hub.mu.lock().host_confs.as_mut() {
                        confs.remove(name);
                    }
                    let me = self.me.clone();
                    let retry = Box::new(move || {
                        if let Some(h) = me.upgrade() {
                            std::thread::spawn(move || h.apply_hosts());
                        }
                    });
                    self.registry.put(Arc::new(FailedHost::new(name, sb_hosts::redact(&e.to_string()), retry)), None);
                    self.retry_hosts_soon();
                    continue;
                }
            };
            self.registry.put(hh.clone(), Some(self.factory.as_ref()));
            if let Some(w) = hh.as_watcher() {
                let (me, name, watched) = (self.me.clone(), name.clone(), Arc::downgrade(&hh));
                w.on_state(Box::new(move |st| {
                    let (Some(me), Some(watched)) = (me.upgrade(), watched.upgrade()) else { return };
                    if Arc::ptr_eq(&me.registry.get(&name), &watched) {
                        me.host_state_changed(&name, st);
                    }
                }));
            }
            self.factory.begin(&hh);
        }
    }

    /// Go `h.makeHost(c)`.
    pub fn make_host(&self, c: &HostConfig) -> anyhow::Result<Arc<dyn Host>> {
        if !c.preset.is_empty() {
            return self.factory.preset_host(c);
        }
        match c.kind.as_str() {
            "ssh" | "" => {
                if c.target.is_empty() {
                    anyhow::bail!("no ssh target");
                }
                let s = self.factory.ssh_host(&c.name, &c.target, &ssh_test_opts(), &wake_command(c));
                Ok(self.factory.with_helper(s, c))
            }
            "docker" | "devcontainer" => self.factory.container_host(c),
            k => anyhow::bail!("unknown host kind {}", sb_core::style::go_quote(k)),
        }
    }

    /// Go `h.retryHostsSoon()`: apply the hosts again in a minute (once).
    pub fn retry_hosts_soon(&self) {
        let Some(hub) = self.hub() else { return };
        let mut i = hub.mu.lock();
        if i.host_retry.is_some() {
            return;
        }
        let me = self.me.clone();
        i.host_retry = Some(Timer::after(self.config.host_retry_delay, move || {
            let Some(h) = me.upgrade() else { return };
            if let Some(hub) = h.hub() {
                hub.mu.lock().host_retry = None;
            }
            h.apply_hosts();
        }));
    }

    /// Go `h.UpdateSettings(fn)`: change the settings through the hub, then apply the hosts
    /// again if they were applied before.
    pub fn update_settings(&self, mut f: impl FnMut(&mut Settings)) {
        let Some(hub) = self.hub() else { return };
        self.services.update_settings(&hub, &mut f);
        if hub.mu.lock().host_confs.is_some() {
            let h = self.arc();
            std::thread::spawn(move || h.apply_hosts());
        }
    }

    // ------------------------------------------------------------ connection state

    /// Go `h.hostStateChanged(name, st)`.
    pub fn host_state_changed(&self, name: &str, st: State) {
        let Some(hub) = self.hub() else { return };
        let mut working = Vec::new();
        for a in hub.agents() {
            let on = {
                let i = a.mu.lock();
                let on = i.meta.host == name;
                if on && matches!(i.state, AgentState::Working | AgentState::NeedsYou | AgentState::Starting) {
                    working.push(i.meta.title.clone());
                }
                on
            };
            if on {
                a.changed();
            }
        }
        if st == State::Connected {
            self.flush_host_queue(name);
            self.reconnected(name);
        }
        let news = {
            let mut i = hub.mu.lock();
            let was_down = i.host_down.get(name).copied().unwrap_or(false);
            let news = (st == State::Connected && was_down) || (st == State::Unreachable && !was_down);
            if st != State::Connecting {
                i.host_down.insert(name.to_string(), st == State::Unreachable);
            }
            news
        };
        if news {
            let mut extra = Map::new();
            extra.insert("host".into(), Value::String(name.to_string()));
            let event = if st == State::Connected { "host-up" } else { "host-down" };
            hub.scripts().event(event, None, Some(extra));
        }
        if !working.is_empty() && news {
            let what = if st == State::Connected { "is back" } else { "went offline" };
            let line = format!("Host {name} {what}; its sessions: {}.", sb_core::caps::name_some(&working, 5));
            hub.mu.lock().reports.push(line);
            self.services.flush_reports(&hub);
        }
        hub.each(|v| v.hosts_changed());
    }

    /// Go `h.reconnected(name)`: catch up on everything that waited for the host.
    pub fn reconnected(&self, name: &str) {
        let Some(hub) = self.hub() else { return };
        let svc = self.services.clone();
        if hub.dispatcher.meta().host == name {
            let (s, h) = (svc.clone(), hub.clone());
            std::thread::spawn(move || s.check_dispatcher(&h));
            let d = hub.dispatcher.clone();
            std::thread::spawn(move || d.flush_queued());
        }
        for a in hub.agents() {
            if a.meta().host == name {
                let (s, a2) = (svc.clone(), a.clone());
                std::thread::spawn(move || s.refresh_branch(&a2));
                let a2 = a.clone();
                std::thread::spawn(move || a2.flush_queued());
                svc.refresh_changes(&hub, &a);
            }
        }
        let (s, h, on) = (svc.clone(), hub.clone(), name.to_string());
        std::thread::spawn(move || s.load_host_models(&h, &on));
        let (s, h, on) = (svc.clone(), hub.clone(), name.to_string());
        std::thread::spawn(move || s.read_codex_limits(&h, &on));
        let (s, h, on) = (svc.clone(), hub.clone(), name.to_string());
        std::thread::spawn(move || s.read_claude_limits(&h, &on));
        let list = self.take_dropped(name);
        if !list.is_empty() && !hub.mu.lock().views.is_empty() {
            svc.confirm_reconnect(&hub, name, list);
        }
    }

    /// Go `h.lateHistory(a)`: replay a Claude session's transcript once its host connects,
    /// unless entries arrived meanwhile.
    pub fn late_history(&self, a: &Arc<Agent>) {
        if !self.services.is_claude_driver(a) {
            return;
        }
        let Some(hub) = self.hub() else { return };
        let m = a.meta();
        let b = match self.services.claude_transcript(&hub, &m) {
            Ok(b) => b,
            Err(e) => {
                self.services.log(&format!("history of {}: {e}", m.title));
                return;
            }
        };
        let svc = self.services.clone();
        a.event(move |i| {
            if !i.entries.is_empty() {
                return false;
            }
            let (st, act) = (i.state, i.activity.clone());
            svc.claude_replay(i, &b);
            i.state = st;
            i.activity = act;
            true
        });
    }

    /// Go `h.noteInterrupted(a)`.
    pub fn note_interrupted(&self, a: &Arc<Agent>) {
        if let Some(hub) = self.hub() {
            hub.note_interrupted(a);
        }
    }

    /// Go `h.takeDropped(on)`: the sessions a drop on `on` interrupted that still are.
    pub fn take_dropped(&self, on: &str) -> Vec<Arc<Agent>> {
        let Some(hub) = self.hub() else { return vec![] };
        let list = hub.mu.lock().dropped.remove(on).unwrap_or_default();
        list.into_iter().filter(|a| a.mu.lock().state == AgentState::Interrupted).collect()
    }

    /// Go `h.ResumeDropped(list)`: tell each still-interrupted session to carry on.
    pub fn resume_dropped(&self, list: &[Arc<Agent>]) {
        for a in list {
            let note = {
                let i = a.mu.lock();
                dropped_note(i.state, &i.meta.last)
            };
            if let Some(note) = note {
                let a = a.clone();
                std::thread::spawn(move || a.send_from(note, "switchboard"));
            }
        }
    }

    // ------------------------------------------------------------ rows

    /// Go `h.hostRows()`: what `list_hosts` and Settings > Hosts show for each host.
    pub fn host_rows(&self) -> Vec<Value> {
        let Some(hub) = self.hub() else { return vec![] };
        let set = hub.settings();
        let mut running: HashMap<String, i64> = HashMap::new();
        for a in hub.agents() {
            if !Arc::ptr_eq(&a, &hub.dispatcher) && holds_slot(&a) {
                *running.entry(a.meta().host).or_default() += 1;
            }
        }
        let limits = hub.limits();
        let now = GoTime::now();
        let account_rows = |on: &str, list: &[Account], agents: Option<&[String]>| -> Vec<Value> {
            let mut names = vec![String::new()];
            names.extend(accounts::account_names_of(list));
            names
                .iter()
                .map(|name| {
                    let mut usage = Map::new();
                    for p in sb_core::providers::PROVIDERS {
                        if !set.covers(on, name, p) {
                            continue;
                        }
                        let key = accounts::account_key(p, on, name);
                        let l = limits.get(&key);
                        let mut why = hub.usage_why(&key);
                        if l.is_none() && why.is_empty() && agents.is_some_and(|a| !a.iter().any(|x| x == p)) {
                            why = format!("{} is not installed on {}", sb_core::providers::provider_name(p), host_label(on));
                        }
                        usage.insert(p.to_string(), limit_row(l, &why, &now));
                    }
                    let login = hub.login_of(&accounts::account_key("claude", on, name));
                    let name = if name.is_empty() { DEFAULT_ACCOUNT } else { name.as_str() };
                    json!({"name": name, "usage": usage, "claude_login": login_row(&login)})
                })
                .collect()
        };
        let bins: HashMap<String, String> = hub.bins.clone().into_iter().collect();
        let agents_on = |on: &str| -> Vec<String> {
            sb_core::providers::PROVIDERS
                .iter()
                .filter(|p| {
                    if on.is_empty() {
                        sb_core::providers::check_bin(&bins, p).is_ok()
                    } else {
                        self.which_on(on, &[], p).is_ok_and(|path| !path.is_empty())
                    }
                })
                .map(|p| p.to_string())
                .collect()
        };
        let load_of = |on: &str| self.services.load_of(&hub, on).unwrap_or_default();
        let here = agents_on("");
        let mut rows = vec![json!({
            "name": host_label(""), "kind": HERE, "state": "connected", "running": running.get("").copied().unwrap_or(0),
            "cap": host_cap(&set, ""), "load": load_of(""), "agents": here, "accounts": account_rows("", &set.accounts, Some(&here)),
            "placeable": true,
        })];
        for c in &set.hosts {
            let st = self.host_state(&c.name);
            let agents = (st == State::Connected).then(|| agents_on(&c.name));
            let kind = if c.kind.is_empty() { "ssh" } else { c.kind.as_str() };
            let mut row = json!({
                "name": c.name, "kind": kind, "state": st.to_string(), "running": running.get(&c.name).copied().unwrap_or(0),
                "cap": host_cap(&set, &c.name), "accounts": account_rows(&c.name, &c.accounts, agents.as_deref()), "placeable": c.placeable,
            });
            if !c.repos.is_empty() {
                row["repos"] = serde_json::to_value(&c.repos).unwrap_or(Value::Null);
            }
            if let Some(agents) = agents {
                row["load"] = Value::String(load_of(&c.name));
                row["agents"] = json!(agents);
            } else {
                let why = self.registry.get(&c.name).last_error();
                if !why.is_empty() {
                    row["why"] = Value::String(why);
                }
            }
            rows.push(row);
        }
        rows
    }

}

/// Go `waitConnected(ctx, h)` (helper.go): poll every 100ms until `h` connects.
pub fn wait_connected(ctx: &Ctx, h: &dyn Host) -> anyhow::Result<()> {
    while h.state() != State::Connected {
        if let Some(e) = ctx.err() {
            let last = h.last_error();
            if !last.is_empty() {
                anyhow::bail!(last);
            }
            return Err(e.into());
        }
        let wait = ctx.remaining().map_or(Duration::from_millis(100), |r| r.min(Duration::from_millis(100)));
        std::thread::sleep(wait.max(Duration::from_millis(1)));
    }
    Ok(())
}

/// Which note `ResumeDropped` sends a session, if it is still interrupted.
pub fn dropped_note(state: AgentState, last: &str) -> Option<&'static str> {
    match state {
        AgentState::Interrupted if last == "background" => Some(DROP_BACKGROUND_NOTE),
        AgentState::Interrupted => Some(DROP_NOTE),
        _ => None,
    }
}

/// Go `a.holdsSlot()` (caps.go).
pub fn holds_slot(a: &Agent) -> bool {
    let i = a.mu.lock();
    i.claimed || matches!(i.state, AgentState::Starting | AgentState::Working | AgentState::NeedsYou)
}

/// Go `Settings.hostCap(name)`: sessions allowed at once on a host ("" is this machine).
pub fn host_cap(s: &Settings, name: &str) -> i64 {
    if name.is_empty() {
        return sb_core::caps::session_cap(s.no_session_cap, s.session_cap);
    }
    match s.host(name).map(|c| c.cap) {
        None | Some(0) => DEFAULT_HOST_CAP,
        Some(c) if c < 0 => 0,
        Some(c) => c,
    }
}

/// Go `accountKey(m)`.
pub fn account_key(m: &Meta) -> String {
    accounts::account_key(&m.provider, &m.host, &m.account)
}

/// Go `sameConnection(a, b)`: whether two configs connect the same way.
pub fn same_connection(a: &HostConfig, b: &HostConfig) -> bool {
    a.kind == b.kind
        && a.target == b.target
        && a.context == b.context
        && a.container == b.container
        && a.user == b.user
        && a.folder == b.folder
        && a.plain_ssh == b.plain_ssh
        && a.preset == b.preset
        && a.workspace == b.workspace
}

/// Go `HostConfig.quietLimit()` (helper.go).
pub fn quiet_limit(c: &HostConfig) -> Duration {
    if c.quiet_hours > 0 {
        return Duration::from_secs(c.quiet_hours as u64 * 3600);
    }
    HELPER_IDLE_KILL
}

/// Go `HostConfig.idleMinutes()` (presets.go) as a duration; zero means never.
pub fn idle_limit(c: &HostConfig) -> Duration {
    let m = sb_core::presets::idle_minutes(c.idle_minutes.clamp(i32::MIN as i64, i32::MAX as i64) as i32, &c.preset);
    Duration::from_secs(m.max(0) as u64 * 60)
}

/// Go `wakeCommand(c)`.
pub fn wake_command(c: &HostConfig) -> String {
    if !c.wake.is_empty() {
        return c.wake.clone();
    }
    sb_core::presets::preset_wake(&c.preset, &c.workspace)
}

/// Go `tuneHost(c)`: apply the settings that need no reconnect. Go only sets the helper's
/// idle kill and the ssh wake command; sb-hosts' hooks also take the idle limit.
pub fn tune_host(registry: &HostRegistry, c: &HostConfig) {
    let hh = registry.get(&c.name);
    let wake = Some(wake_command(c));
    match hh.as_hostd() {
        Some(x) => {
            x.set_idle_kill(quiet_limit(c));
            x.tune_underlying_ssh(idle_limit(c), wake);
        }
        None => hh.tune_ssh(idle_limit(c), wake),
    }
}

/// Go `sshTestOpts()`.
pub fn ssh_test_opts() -> Vec<String> {
    match std::env::var("SWITCHBOARD_SSH_CONFIG") {
        Ok(f) if !f.is_empty() => vec!["-F".into(), f],
        _ => vec![],
    }
}

/// Go `hostLabel(name)`.
pub fn host_label(name: &str) -> &str {
    if name.is_empty() {
        HERE
    } else {
        name
    }
}

/// Go `shortPath(p)` (agent.go): `~` for the home folder, last three folders of long paths.
pub fn short_path(p: &str) -> String {
    let mut p = p.to_string();
    let home = sb_core::place::home_dir();
    if !home.is_empty() && p.starts_with(&home) {
        p = format!("~{}", &p[home.len()..]);
    }
    let sep = std::path::MAIN_SEPARATOR;
    let parts: Vec<&str> = p.split(sep).collect();
    if parts.len() > 4 {
        p = format!("…{sep}{}", parts[parts.len() - 3..].join(&sep.to_string()));
    }
    p
}

/// Go `Settings.translateFolder(on, dir)`: the folder on host `on` paired with `dir` here.
pub fn translate_folder(s: &Settings, on: &str, dir: &str) -> (String, bool) {
    let Some(c) = s.host(on) else { return (dir.to_string(), false) };
    let clean = real_path(&clean_local(dir));
    for r in &c.repos {
        if r.local.is_empty() || r.remote.is_empty() {
            continue;
        }
        let l = real_path(&sb_core::place::expand_home(&r.local));
        if clean == l {
            return (r.remote.clone(), true);
        }
        if let Some(rel) = go_rel(std::path::MAIN_SEPARATOR, &l, &clean) {
            if !rel.starts_with("..") {
                return (format!("{}/{}", r.remote, rel.replace(std::path::MAIN_SEPARATOR, "/")), true);
            }
        }
    }
    (dir.to_string(), false)
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use sb_core::traits::{ScriptHost, ViewSink};
    use sb_hosts::Info;
    use sb_core::types::{Limits, Login, RepoMap};
    use std::any::Any;
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct Scripts(parking_lot::Mutex<Vec<String>>);
    impl ScriptHost for Scripts {
        fn event(&self, name: &str, _: Option<&Arc<Agent>>, extra: Option<Map<String, Value>>) {
            let host = extra.and_then(|m| m.get("host").and_then(|v| v.as_str()).map(str::to_string)).unwrap_or_default();
            self.0.lock().push(format!("{name}:{host}"));
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    #[derive(Default)]
    struct View(AtomicUsize);
    impl ViewSink for View {
        fn hosts_changed(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    fn meta(title: &str, host: &str) -> Meta {
        Meta { id: format!("id-{title}"), title: title.into(), host: host.into(), ..Default::default() }
    }

    fn account(name: &str, env: &[(&str, &str)]) -> Account {
        Account { name: name.into(), env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
    }

    #[test]
    fn host_cap_follows_the_settings() {
        let mut s = Settings::default();
        assert_eq!(host_cap(&s, ""), 6);
        s.session_cap = 3;
        assert_eq!(host_cap(&s, ""), 3);
        s.no_session_cap = true;
        assert_eq!(host_cap(&s, ""), 0);
        assert_eq!(host_cap(&s, "nowhere"), DEFAULT_HOST_CAP);
        s.hosts = vec![
            HostConfig { name: "zero".into(), ..Default::default() },
            HostConfig { name: "none".into(), cap: -1, ..Default::default() },
            HostConfig { name: "two".into(), cap: 2, ..Default::default() },
        ];
        assert_eq!(host_cap(&s, "zero"), 6);
        assert_eq!(host_cap(&s, "none"), 0);
        assert_eq!(host_cap(&s, "two"), 2);
        assert!(s.low_on(""));
        assert!(s.low_on("two"));
    }

    #[test]
    fn accounts_resolve_per_host() {
        let mut s = Settings { accounts: vec![account("work", &[("CLAUDE_CONFIG_DIR", "/c2")])], ..Default::default() };
        s.hosts = vec![HostConfig { name: "box".into(), accounts: vec![account("alt", &[("CODEX_HOME", "/x")])], ..Default::default() }];
        assert_eq!(s.resolve_account("", "Default"), (String::new(), true));
        assert_eq!(s.resolve_account("", "work"), ("work".into(), true));
        assert_eq!(s.resolve_account("box", "work"), ("work".into(), false));
        assert_eq!(s.resolve_account("box", "alt"), ("alt".into(), true));
        assert!(s.covers("", "work", "claude"));
        assert!(!s.covers("", "work", "codex"));
        assert!(s.covers("box", "alt", "codex"));
        assert!(!s.covers("box", "alt", "claude"));
        assert!(s.covers("box", "missing", "claude"));
        assert!(s.covers_key("claude"));
        assert!(!s.covers_key("codex@/work"));
        assert!(s.covers_key("codex@box/alt"));
        let m = Meta { provider: "codex".into(), host: "box".into(), account: "alt".into(), ..Default::default() };
        assert_eq!(account_key(&m), "codex@box/alt");
        assert_eq!(account_key(&Meta::default()), "claude");
        assert!(check_account(&account("ok", &[("CLAUDE_CONFIG_DIR", "~/.c")])).is_ok());
        assert!(check_account(&account("bad", &[("API_KEY", "x")])).is_err());
    }

    #[test]
    fn account_env_expands_home_on_the_host() {
        let r = rig();
        r.put(TestHost::new("box").info(Info { home: "/home/u".into(), ..Default::default() }).arc());
        r.settings(|s| {
            s.hosts = vec![HostConfig {
                name: "box".into(),
                accounts: vec![account("alt", &[("CLAUDE_CONFIG_DIR", "~/.claude-alt"), ("A", "1")])],
                ..Default::default()
            }]
        });
        let env = r.hosts.session_env(&Meta { host: "box".into(), account: "alt".into(), ..Default::default() });
        assert_eq!(env, vec!["A=1".to_string(), "CLAUDE_CONFIG_DIR=/home/u/.claude-alt".to_string()]);
        assert!(r.hosts.session_env(&Meta { host: "box".into(), ..Default::default() }).is_empty());
    }

    #[test]
    fn same_connection_ignores_settings_that_need_no_reconnect() {
        let a = ssh("a", "me@box");
        let mut b = a.clone();
        b.cap = 3;
        b.wake = "wake".into();
        b.quiet_hours = 2;
        b.repos = vec![RepoMap { local: "l".into(), remote: "r".into() }];
        assert!(same_connection(&a, &b));
        for f in [
            |c: &mut HostConfig| c.kind = "docker".into(),
            |c: &mut HostConfig| c.target = "x".into(),
            |c: &mut HostConfig| c.context = "x".into(),
            |c: &mut HostConfig| c.container = "x".into(),
            |c: &mut HostConfig| c.user = "x".into(),
            |c: &mut HostConfig| c.folder = "x".into(),
            |c: &mut HostConfig| c.plain_ssh = true,
            |c: &mut HostConfig| c.preset = "coder".into(),
            |c: &mut HostConfig| c.workspace = "x".into(),
        ] {
            let mut c = a.clone();
            f(&mut c);
            assert!(!same_connection(&a, &c), "{c:?}");
        }
    }

    #[test]
    fn wake_quiet_and_idle_limits_follow_the_config() {
        let mut c = ssh("a", "t");
        assert_eq!(wake_command(&c), "");
        c.preset = "coder".into();
        c.workspace = "ws".into();
        assert_eq!(wake_command(&c), sb_core::presets::preset_wake("coder", "ws"));
        assert!(wake_command(&c).contains("start") && wake_command(&c).contains("ws"), "{}", wake_command(&c));
        c.wake = "my-wake".into();
        assert_eq!(wake_command(&c), "my-wake");
        assert_eq!(quiet_limit(&c), Duration::from_secs(24 * 3600));
        c.quiet_hours = 3;
        assert_eq!(quiet_limit(&c), Duration::from_secs(3 * 3600));
        assert_eq!(idle_limit(&c), Duration::from_secs(sb_core::presets::PRESET_IDLE as u64 * 60));
        c.idle_minutes = 5;
        assert_eq!(idle_limit(&c), Duration::from_secs(300));
        c.idle_minutes = -1;
        assert_eq!(idle_limit(&c), Duration::ZERO);
    }

    #[test]
    fn labels_and_short_paths() {
        assert_eq!(host_label(""), HERE);
        assert_eq!(host_label("box"), "box");
        assert!(here_title().starts_with("This "));
        let r = rig();
        r.put(TestHost::new("box").info(Info { home: "/home/u".into(), ..Default::default() }).arc());
        assert_eq!(r.hosts.short_path_on("box", "/home/u/x"), "~/x");
        assert_eq!(r.hosts.short_path_on("box", "/home/u"), "~");
        assert_eq!(r.hosts.short_path_on("box", "/home/user2/x"), "/home/user2/x");
        assert_eq!(r.hosts.short_path_on("box", "/home/u/a/b/c/d"), "…/b/c/d");
        assert_eq!(r.hosts.short_path_on("box", "/srv/a/b/c"), "…/a/b/c");
        r.put(TestHost::new("down").with_state(State::Unreachable).info(Info { home: "/home/u".into(), ..Default::default() }).arc());
        assert_eq!(r.hosts.short_path_on("down", "/home/u/x"), "/home/u/x");
        #[cfg(unix)]
        {
            let home = sb_core::place::home_dir();
            assert_eq!(short_path(&format!("{home}/x")), "~/x");
            assert_eq!(short_path("/a/b/c/d/e"), "…/c/d/e");
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_folder_here_translates_to_its_pair_on_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("app");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        let repo_s = repo.to_string_lossy().into_owned();
        let s = Settings {
            hosts: vec![HostConfig {
                name: "box".into(),
                repos: vec![RepoMap { local: String::new(), remote: "/nope".into() }, RepoMap { local: repo_s.clone(), remote: "/srv/app".into() }],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(translate_folder(&s, "box", &repo_s), ("/srv/app".into(), true));
        assert_eq!(translate_folder(&s, "box", &format!("{repo_s}/sub/")), ("/srv/app/sub".into(), true));
        assert_eq!(translate_folder(&s, "box", &format!("{repo_s}/sub/deeper")), ("/srv/app/sub/deeper".into(), true));
        let outside = dir.path().to_string_lossy().into_owned();
        assert_eq!(translate_folder(&s, "box", &outside), (outside.clone(), false));
        assert_eq!(translate_folder(&s, "nobox", &repo_s), (repo_s.clone(), false));
    }

    #[test]
    fn remote_home_expands_tilde_on_the_host() {
        let r = rig();
        r.put(TestHost::new("box").info(Info { home: "/home/u".into(), ..Default::default() }).arc());
        assert_eq!(r.hosts.remote_home("box", "~/code"), "/home/u/code");
        assert_eq!(r.hosts.remote_home("box", "~"), "/home/u");
        assert_eq!(r.hosts.remote_home("box", "/srv"), "/srv");
        assert_eq!(r.hosts.remote_home("gone", "~/code"), "~/code");
        assert_eq!(r.hosts.remote_home("", "~/x/../y"), sb_core::place::expand_home("~/y"));
    }

    // hostpath_test.go: TestClaudesFolderOnAHostFollowsItsLoginEnvironment
    #[test]
    fn claudes_folder_on_a_host_follows_its_login_environment() {
        let r = rig();
        r.put(
            TestHost::new("envbox")
                .info(Info { os: "linux".into(), home: "/home/u".into(), env: vec!["CLAUDE_CONFIG_DIR=/home/u/.claude-2".into()], ..Default::default() })
                .arc(),
        );
        let got = r.hosts.claude_config_dir(&Meta { host: "envbox".into(), ..Default::default() });
        assert_eq!(got, "/home/u/.claude-2", "claude's folder on the host: {got:?}");
    }

    #[test]
    fn claudes_folder_prefers_the_account_then_defaults_to_home() {
        let r = rig();
        r.put(TestHost::new("box").info(Info { home: "/home/u".into(), ..Default::default() }).arc());
        r.settings(|s| {
            s.hosts = vec![HostConfig { name: "box".into(), accounts: vec![account("alt", &[("CLAUDE_CONFIG_DIR", "~/.c3")])], ..Default::default() }]
        });
        assert_eq!(r.hosts.claude_config_dir(&Meta { host: "box".into(), account: "alt".into(), ..Default::default() }), "/home/u/.c3");
        assert_eq!(r.hosts.claude_config_dir(&Meta { host: "box".into(), ..Default::default() }), "/home/u/.claude");
    }

    #[test]
    fn which_on_reads_the_host_and_caches() {
        let r = rig();
        let runs = Arc::new(AtomicUsize::new(0));
        let n = runs.clone();
        r.put(
            TestHost::new("box")
                .run_hook(move |c| {
                    n.fetch_add(1, Ordering::SeqCst);
                    let name = c.argv.last().cloned().unwrap_or_default();
                    Some(Ok(if name == "claude" {
                        sb_hosts::CmdResult { out: b"/home/u/.local/bin/claude\n".to_vec(), ..Default::default() }
                    } else {
                        sb_hosts::CmdResult { code: 1, ..Default::default() }
                    }))
                })
                .arc(),
        );
        assert_eq!(r.hosts.which_on("box", &[], "claude").unwrap(), "/home/u/.local/bin/claude");
        assert_eq!(r.hosts.which_on("box", &[], "claude").unwrap(), "/home/u/.local/bin/claude");
        assert_eq!(runs.load(Ordering::SeqCst), 1, "the second look came from the cache");
        assert_eq!(r.hosts.which_on("box", &[], "codex").unwrap(), "");
        assert!(r.hosts.which_on("gone", &[], "codex").is_err());
        assert_eq!(r.hosts.bin_for("box", "claude"), "/home/u/.local/bin/claude");
        assert_eq!(r.hosts.bin_for("box", "codex"), "codex");
    }

    #[test]
    fn host_ready_names_what_is_wrong() {
        let r = rig();
        assert!(r.hosts.host_ready("").is_ok());
        let e = r.hosts.host_ready("vm").unwrap_err().to_string();
        assert_eq!(e, r#"there is no host named "vm"; list_hosts shows the hosts"#);
        r.set_hosts(vec![ssh("vm", "t")]);
        r.put(TestHost::new("vm").with_state(State::Unreachable).last_error("ssh: no route").arc());
        assert_eq!(r.hosts.host_ready("vm").unwrap_err().to_string(), "host vm: it is unreachable: ssh: no route");
        r.put(TestHost::new("vm").arc());
        assert!(r.hosts.host_ready("vm").is_ok());
    }

    #[test]
    fn waking_an_idle_helper_waits_for_it_to_connect() {
        let r = rig();
        r.set_hosts(vec![ssh("idle", "t")]);
        let h = TestHost::new("idle").helper("b1").with_state(State::Connecting).arc();
        h.fake_helper().suspended.store(true, Ordering::SeqCst);
        r.put(h.clone());
        assert!(r.hosts.suspended("idle"));
        let h2 = h.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            h2.set_state(State::Connected);
        });
        r.hosts.wake_idle("idle").unwrap();
        assert_eq!(h.fake_helper().resumed.load(Ordering::SeqCst), 1);
        assert_eq!(h.state(), State::Connected);
        assert!(!r.hosts.suspended("idle"));
        // Not suspended: nothing to do.
        r.hosts.wake_idle("idle").unwrap();
        assert_eq!(h.fake_helper().resumed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn waiting_for_a_host_that_never_connects_reports_its_last_error() {
        let h = TestHost::new("x").with_state(State::Connecting).last_error("auth failed");
        let ctx = Ctx::background().with_timeout(Duration::from_millis(50));
        assert_eq!(wait_connected(&ctx, &h).unwrap_err().to_string(), "auth failed");
        let h = TestHost::new("x").with_state(State::Connecting);
        let ctx = Ctx::background().with_timeout(Duration::from_millis(50));
        assert_eq!(wait_connected(&ctx, &h).unwrap_err().to_string(), "context deadline exceeded");
    }

    #[test]
    fn host_state_is_connected_here_and_in_a_demo() {
        let r = rig();
        assert_eq!(r.hosts.host_state(""), State::Connected);
        assert_eq!(r.hosts.host_state("gone"), State::Unreachable);
        r.hub.demo.store(true, Ordering::SeqCst);
        assert_eq!(r.hosts.host_state("gone"), State::Connected);
    }

    #[test]
    fn applying_hosts_builds_tunes_rebuilds_and_drops() {
        let r = rig();
        r.set_hosts(vec![
            ssh("a", "me@a"),
            HostConfig { name: "d".into(), kind: "docker".into(), container: "c1".into(), ..Default::default() },
            HostConfig { name: "p".into(), kind: "ssh".into(), preset: "coder".into(), workspace: "ws".into(), ..Default::default() },
        ]);
        r.hosts.apply_hosts();
        let made = r.factory.made.lock().clone();
        assert_eq!(made, vec!["ssh(me@a,):a".to_string(), "docker:d".into(), "preset:p".into()]);
        assert_eq!(r.factory.begun.lock().len(), 3);
        assert!(r.hosts.registry.has("a") && r.hosts.registry.has("d") && r.hosts.registry.has("p"));
        assert_eq!(r.hub.mu.lock().host_confs.as_ref().map(|c| c.len()), Some(3));

        // A change that needs no reconnect only tunes the host.
        let a1 = r.hosts.registry.get("a");
        r.settings(|s| {
            s.hosts[0].cap = 4;
            s.hosts[0].wake = "wake-a".into();
        });
        r.hosts.apply_hosts();
        assert_eq!(r.factory.made.lock().len(), 3, "nothing rebuilt");
        assert!(Arc::ptr_eq(&a1, &r.hosts.registry.get("a")));

        // A new target rebuilds it and closes the old connection; a removed host is dropped.
        r.settings(|s| {
            s.hosts[0].target = "me@a2".into();
            s.hosts.remove(1);
        });
        r.hosts.apply_hosts();
        assert_eq!(r.factory.made.lock().last().unwrap(), "ssh(me@a2,wake-a):a");
        assert!(!Arc::ptr_eq(&a1, &r.hosts.registry.get("a")));
        assert!(!r.hosts.registry.has("d"));
        assert_eq!(r.hosts.registry.get("d").state(), State::Unreachable);
    }

    #[test]
    fn tuning_reaches_the_helper_or_the_ssh_transport() {
        let r = rig();
        let helper = TestHost::new("h").helper("b1").arc();
        let plain = TestHost::new("s").arc();
        r.factory.hosts.lock().insert("h".into(), helper.clone());
        r.factory.hosts.lock().insert("s".into(), plain.clone());
        r.set_hosts(vec![ssh("h", "t"), ssh("s", "t")]);
        r.hosts.apply_hosts();
        r.settings(|s| {
            for c in s.hosts.iter_mut() {
                c.quiet_hours = 2;
                c.wake = "w".into();
                c.idle_minutes = 7;
            }
        });
        r.hosts.apply_hosts();
        assert_eq!(*helper.fake_helper().idle_kill.lock(), Some(Duration::from_secs(7200)));
        assert_eq!(*helper.fake_helper().tuned.lock(), Some((Duration::from_secs(420), Some("w".into()))));
        assert_eq!(*plain.tuned.lock(), Some((Duration::from_secs(420), Some("w".into()))));
    }

    #[test]
    fn a_host_that_cannot_be_set_up_shows_why_and_is_retried() {
        let r = rig();
        r.set_hosts(vec![ssh("nt", ""), HostConfig { name: "odd".into(), kind: "weird".into(), ..Default::default() }]);
        r.hosts.apply_hosts();
        assert_eq!(r.hosts.registry.get("nt").last_error(), "could not set up: no ssh target");
        assert_eq!(r.hosts.registry.get("odd").last_error(), r#"could not set up: unknown host kind "weird""#);
        assert!(r.services.logs.lock().iter().any(|l| l == "host nt: no ssh target"));
        assert!(r.hub.mu.lock().host_confs.as_ref().is_some_and(|c| c.is_empty()));
        // Fixing the settings lets the timed retry build it.
        r.settings(|s| s.hosts[0].target = "me@nt".into());
        assert!(wait_until(|| r.factory.made.lock().iter().any(|m| m == "ssh(me@nt,):nt")), "the retry applied the hosts");
        assert!(wait_until(|| r.hub.mu.lock().host_retry.is_none() || r.hosts.registry.get("nt").last_error().is_empty()));
    }

    #[test]
    fn a_failed_host_reconnects_by_applying_again() {
        let r = rig();
        *r.factory.preset_err.lock() = Some("gh: not logged in, token sk-ant-abc123".into());
        r.set_hosts(vec![HostConfig { name: "cs".into(), preset: "codespaces".into(), ..Default::default() }]);
        r.hosts.apply_hosts();
        assert_eq!(r.hosts.registry.get("cs").last_error(), "could not set up: gh: not logged in, token [hidden]");
        *r.factory.preset_err.lock() = None;
        r.hosts.registry.get("cs").reconnect();
        assert!(wait_until(|| r.hosts.registry.get("cs").last_error().is_empty()));
    }

    #[test]
    fn state_changes_reach_sessions_scripts_reports_and_views() {
        let r = rig();
        let scripts = Arc::new(Scripts::default());
        r.hub.install_scripts(scripts.clone());
        let view = Arc::new(View::default());
        r.hub.attach(view.clone());
        let host = TestHost::new("box").watching().arc();
        r.factory.hosts.lock().insert("box".into(), host.clone());
        r.set_hosts(vec![ssh("box", "t")]);
        r.hosts.apply_hosts();
        let a = r.agent(meta("Alpha", "box"));
        a.mu.lock().state = AgentState::Working;
        r.agent(meta("Idle", "box"));
        r.agent(meta("Elsewhere", ""));

        host.set_state(State::Unreachable);
        assert_eq!(r.hub.mu.lock().reports, vec!["Host box went offline; its sessions: Alpha.".to_string()]);
        assert!(r.services.called("flush_reports"));
        assert_eq!(scripts.0.lock().clone(), vec!["host-down:box".to_string()]);
        assert_eq!(r.hub.mu.lock().host_down.get("box"), Some(&true));
        assert_eq!(view.0.load(Ordering::SeqCst), 1);

        // Connecting is not news and does not change what is known.
        host.set_state(State::Connecting);
        assert_eq!(scripts.0.lock().len(), 1);
        assert_eq!(r.hub.mu.lock().host_down.get("box"), Some(&true));

        host.set_state(State::Connected);
        assert_eq!(scripts.0.lock().last().unwrap(), "host-up:box");
        assert_eq!(r.hub.mu.lock().reports.last().unwrap(), "Host box is back; its sessions: Alpha.");
        assert_eq!(r.hub.mu.lock().host_down.get("box"), Some(&false));
        for c in ["refresh_branch:Alpha", "refresh_branch:Idle", "load_host_models:box", "read_codex_limits:box", "read_claude_limits:box"] {
            assert!(r.services.wait_for(c), "{c}");
        }
        assert!(r.services.called("refresh_changes:Alpha"));
        assert!(!r.services.called("refresh_branch:Elsewhere"));
        assert!(!r.services.called("check_dispatcher"));

        // Connected again while not down: no news.
        host.set_state(State::Connected);
        assert_eq!(scripts.0.lock().len(), 2);
    }

    #[test]
    fn a_replaced_host_no_longer_reports_state() {
        let r = rig();
        let old = TestHost::new("box").watching().arc();
        r.factory.hosts.lock().insert("box".into(), old.clone());
        r.set_hosts(vec![ssh("box", "t1")]);
        r.hosts.apply_hosts();
        r.factory.hosts.lock().insert("box".into(), TestHost::new("box").watching().arc());
        r.settings(|s| s.hosts[0].target = "t2".into());
        r.hosts.apply_hosts();
        old.set_state(State::Unreachable);
        assert!(r.hub.mu.lock().host_down.is_empty(), "the old connection's state was ignored");
        assert_eq!(old.closed.load(Ordering::SeqCst), 0, "a host that is not a Closer is not closed");
    }

    #[test]
    fn reconnecting_the_dispatchers_host_checks_it() {
        let r = rig();
        r.hub.dispatcher.mu.lock().meta.host = "box".into();
        r.hosts.reconnected("box");
        assert!(r.services.wait_for("check_dispatcher"));
    }

    #[test]
    fn interrupted_sessions_are_offered_on_reconnect() {
        let r = rig();
        r.hub.attach(Arc::new(View::default()));
        let a = r.agent(meta("A", "box"));
        let b = r.agent(meta("B", "box"));
        a.mu.lock().state = AgentState::Interrupted;
        b.mu.lock().state = AgentState::Interrupted;
        r.hosts.note_interrupted(&a);
        r.hosts.note_interrupted(&b);
        r.hosts.note_interrupted(&a);
        b.mu.lock().state = AgentState::Done;
        r.hosts.reconnected("box");
        assert_eq!(r.services.confirmed.lock().clone(), vec![("box".to_string(), 1)]);
        assert!(r.hosts.take_dropped("box").is_empty(), "taken once");
    }

    #[test]
    fn take_dropped_keeps_only_sessions_still_interrupted() {
        let r = rig();
        let a = r.agent(meta("A", "vm"));
        let b = r.agent(meta("B", "vm"));
        for x in [&a, &b] {
            x.mu.lock().state = AgentState::Interrupted;
            r.hosts.note_interrupted(x);
        }
        b.mu.lock().state = AgentState::Working;
        let got = r.hosts.take_dropped("vm");
        assert_eq!(got.len(), 1);
        assert!(Arc::ptr_eq(&got[0], &a));
        assert!(!r.hub.mu.lock().dropped.contains_key("vm"));
    }

    #[test]
    fn resumed_sessions_get_the_note_for_what_dropped() {
        assert_eq!(dropped_note(AgentState::Interrupted, "background"), Some(DROP_BACKGROUND_NOTE));
        assert_eq!(dropped_note(AgentState::Interrupted, "interrupted"), Some(DROP_NOTE));
        assert_eq!(dropped_note(AgentState::Done, "interrupted"), None);
        assert_eq!(dropped_note(AgentState::Working, "background"), None);
    }

    #[test]
    fn late_history_replays_only_into_an_empty_claude_session() {
        let r = rig();
        let a = r.agent(meta("A", "box"));
        a.mu.lock().state = AgentState::Working;
        a.mu.lock().activity = "Reconnecting".into();
        r.hosts.late_history(&a);
        assert!(r.services.replayed.lock().is_empty(), "not a claude session");

        r.services.claude.store(true, Ordering::SeqCst);
        r.hosts.late_history(&a);
        assert!(r.services.logs.lock().iter().any(|l| l == "history of A: no transcript"));

        *r.services.transcript.lock() = Some(b"{}\n".to_vec());
        r.hosts.late_history(&a);
        assert_eq!(r.services.replayed.lock().clone(), vec![b"{}\n".to_vec()]);
        let i = a.mu.lock();
        assert_eq!((i.state, i.activity.as_str(), i.entries.len()), (AgentState::Working, "Reconnecting", 1));
        drop(i);
        r.hosts.late_history(&a);
        assert_eq!(r.services.replayed.lock().len(), 1, "entries arrived meanwhile");
    }

    #[test]
    fn host_rows_show_each_host() {
        let r = rig();
        r.put(
            TestHost::new("box")
                .run_hook(|c| {
                    let name = c.argv.last().cloned().unwrap_or_default();
                    Some(Ok(if name == "claude" {
                        sb_hosts::CmdResult { out: b"/usr/bin/claude".to_vec(), ..Default::default() }
                    } else {
                        sb_hosts::CmdResult { code: 1, ..Default::default() }
                    }))
                })
                .arc(),
        );
        r.put(TestHost::new("bad").with_state(State::Unreachable).last_error("ssh: timeout").arc());
        r.settings(|s| {
            s.hosts = vec![
                HostConfig {
                    name: "box".into(),
                    cap: 2,
                    placeable: true,
                    repos: vec![RepoMap { local: "~/a".into(), remote: "/srv/a".into() }],
                    accounts: vec![account("alt", &[("CODEX_HOME", "/x")])],
                    ..Default::default()
                },
                HostConfig { name: "bad".into(), kind: "docker".into(), ..Default::default() },
            ]
        });
        let a = r.agent(meta("A", "box"));
        a.mu.lock().state = AgentState::Working;
        r.agent(meta("B", "box")).mu.lock().state = AgentState::Done;
        r.agent(meta("C", "")).mu.lock().claimed = true;
        r.hub.dispatcher.mu.lock().state = AgentState::Working;
        {
            let mut i = r.hub.mu.lock();
            let future = GoTime::now().add_std(Duration::from_secs(3600));
            i.limits.insert("claude@box/".into(), Limits { has_five: true, five: 42.5, five_resets: future, ..Default::default() });
            i.limits.insert("claude@box/alt".into(), Limits { has_week: true, week: 10.0, ..Default::default() });
            i.limit_why.insert("gemini@box/".into(), "gemini: no login".into());
            i.logins.insert("claude@box/".into(), Login { id: "me@x".into(), org: "Org".into(), signed_in: true, known: true });
        }
        let rows = r.hosts.host_rows();
        assert_eq!(rows.len(), 3);
        let here = &rows[0];
        assert_eq!(here["name"], HERE);
        assert_eq!(here["kind"], HERE);
        assert_eq!(here["state"], "connected");
        assert_eq!(here["running"], 1);
        assert_eq!(here["cap"], 6);
        assert_eq!(here["load"], "load of here");
        assert_eq!(here["placeable"], true);
        assert!(here["agents"].is_array());
        assert_eq!(here["accounts"][0]["name"], "default");

        let bx = &rows[1];
        assert_eq!(bx["name"], "box");
        assert_eq!(bx["kind"], "ssh");
        assert_eq!(bx["state"], "connected");
        assert_eq!(bx["running"], 1);
        assert_eq!(bx["cap"], 2);
        assert_eq!(bx["placeable"], true);
        assert_eq!(bx["load"], "load of box");
        assert_eq!(bx["agents"], json!(["claude"]));
        assert_eq!(bx["repos"], json!([{"local": "~/a", "remote": "/srv/a"}]));
        let def = &bx["accounts"][0];
        assert_eq!(def["name"], "default");
        assert_eq!(def["usage"]["claude"]["five_hour_used_percent"], 42.5);
        assert!(def["usage"]["claude"]["five_hour_resets"].is_string());
        assert_eq!(def["usage"]["codex"], json!({"unknown": "Codex is not installed on box"}));
        assert_eq!(def["usage"]["gemini"], json!({"unknown": "gemini: no login"}));
        assert_eq!(def["claude_login"], json!({"id": "me@x", "organization": "Org"}));
        let alt = &bx["accounts"][1];
        assert_eq!(alt["name"], "alt");
        assert!(alt["usage"].get("claude").is_none(), "alt only moves codex's login");
        assert_eq!(alt["usage"]["codex"], json!({"unknown": "Codex is not installed on box"}));
        assert_eq!(alt["claude_login"], "unknown");

        let bad = &rows[2];
        assert_eq!(bad["kind"], "docker");
        assert_eq!(bad["state"], "offline");
        assert_eq!(bad["why"], "ssh: timeout");
        assert!(bad.get("load").is_none() && bad.get("agents").is_none() && bad.get("repos").is_none());
        assert_eq!(bad["accounts"][0]["usage"]["claude"], "unknown", "an offline host does not claim a provider is missing");
    }



    #[test]
    fn updating_settings_applies_hosts_again_once_applied() {
        let r = rig();
        r.update_settings_and_wait(|s| s.hosts = vec![ssh("a", "t")], false);
        assert!(r.factory.made.lock().is_empty(), "hosts were never applied, so none are built");
        r.hosts.apply_hosts();
        r.update_settings_and_wait(|s| s.hosts.push(ssh("b", "t")), true);
        assert!(r.hosts.registry.has("b"));
    }

    impl Rig {
        fn update_settings_and_wait(&self, f: impl FnMut(&mut Settings), applies: bool) {
            let before = self.factory.made.lock().len();
            self.hosts.update_settings(f);
            if applies {
                assert!(wait_until(|| self.factory.made.lock().len() > before));
            } else {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    #[test]
    fn the_registry_retires_helpers_for_their_successors() {
        let factory = TestFactory::default();
        let reg = HostRegistry::new(TestHost::here().arc());
        assert!(reg.get("").is_local());
        let h1 = TestHost::new("box").helper("b1").closing().arc();
        reg.put(h1.clone(), Some(&factory));
        let plain = TestHost::new("box").closing().arc();
        reg.put(plain.clone(), Some(&factory));
        assert_eq!(h1.closed.load(Ordering::SeqCst), 1, "the replaced host is closed");
        assert!(reg.retired("box").is_some(), "the helper is kept for a successor");
        let h2 = TestHost::new("box").helper("b2").arc();
        reg.put(h2.clone(), Some(&factory));
        assert_eq!(factory.inherited.lock().clone(), vec![("box".to_string(), "b1".to_string())]);
        assert!(reg.retired("box").is_none());
        assert_eq!(plain.closed.load(Ordering::SeqCst), 1);
        reg.put(h2.clone(), Some(&factory));
        assert_eq!(factory.inherited.lock().len(), 1, "a host does not inherit itself");
        reg.drop_host("box");
        assert!(reg.retired("box").is_some());
        assert!(!reg.has("box"));
        let c = TestHost::new("c").closing().arc();
        reg.put(c.clone(), None);
        reg.close_all();
        assert_eq!(c.closed.load(Ordering::SeqCst), 1);
        assert_eq!(reg.all().len(), 2);
    }
}
