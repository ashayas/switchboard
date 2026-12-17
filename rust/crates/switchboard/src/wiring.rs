//! Concrete up-call implementations installed onto `Arc<sb_core::Hub>` at startup:
//! - [`AppDrivers`] (`sb_core::traits::DriverFactory`, wrapping `sb_drivers::Factory::with_hooks` + [`DemoDriver`])
//! - [`AppBrowserHost`] (`sb_core::traits::BrowserHost`, backed by `sb_browser::BrowserHost<u64>`)
//! - `sb_mcp::HubMcp` (`sb_core::traits::McpServer`) with [`AppMcpHooks`] (`sb_mcp::HubHooks`) & `SbHosts`
//! - [`AppHostFactory`] & [`AppHostServices`] (`sb_hosts_hub::Hosts`, implementing `HostsHub`)
//! - `sb_scripts::ScriptHost` (implementing `sb_core::traits::ScriptHost`)
//! - [`AppUpdater`] (`sb_core::traits::Updater`, backed by `sb_update::Updater`)

use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use parking_lot::Mutex;
use sb_core::agent::Agent;
use sb_core::hub::Hub;
use sb_core::presets::{preset_config, preset_state, preset_wake};
use sb_core::traits::{AgentRef, BrowserHost, Driver, DriverFactory, Updater};
use sb_core::types::{HostConfig, InstallLink, Meta, Settings};
use sb_drivers::DriverHooks;
use sb_hosts::{Host, Local, SSH};
use sb_hosts_hub::{HostFactory, HostServices, Hosts};
use sb_mcp::{CallCtx, HubHooks, HubMcp, SbHosts};
use sb_scripts::{CoreHub, ScriptHost, StartReq};
use serde_json::{Map, Value};

use crate::container::{docker_transport, runs_as_root};
use crate::demo::DemoDriver;

/// Concrete `DriverFactory`: returns [`DemoDriver`] in demo mode and delegates to
/// `sb_drivers::Factory` (`ClaudeDriver`, `CodexDriver`, `GeminiDriver`) for real sessions.
pub struct AppDrivers {
    inner: sb_drivers::Factory,
}

impl AppDrivers {
    pub fn with_hooks(hub: &Arc<Hub>, hooks: DriverHooks) -> Self {
        Self { inner: sb_drivers::Factory::with_hooks(hub, hooks) }
    }
}

impl DriverFactory for AppDrivers {
    fn driver_for(&self, provider: &str, cloud: bool, demo: bool) -> Arc<dyn Driver> {
        if demo {
            Arc::new(DemoDriver)
        } else {
            self.inner.driver_for(provider, cloud, false)
        }
    }
}

/// Bridges `sb_browser::BrowserHost<u64>` (keyed by `Agent::uid`) to `sb_core::traits::BrowserHost`.
pub struct AppBrowserHost {
    pub inner: Arc<sb_browser::BrowserHost<u64>>,
}

impl AppBrowserHost {
    pub fn new(hub: &Arc<Hub>) -> Arc<Self> {
        let weak: Weak<Hub> = Arc::downgrade(hub);
        let data_dir = sb_platform::data_dir().ok().map(|d| d.join("switchboard").join("browser"));
        let on_change = Arc::new(move |uid: &u64| {
            if let Some(h) = weak.upgrade() {
                if let Some(a) = h.agents().into_iter().find(|a| a.uid == *uid) {
                    h.notify(&a);
                }
            }
        });
        Arc::new(Self { inner: Arc::new(sb_browser::BrowserHost::new(data_dir, on_change)) })
    }
}

impl BrowserHost for AppBrowserHost {
    fn close(&self, a: &AgentRef) {
        self.inner.close(&a.uid);
    }

    fn shutdown(&self) {
        self.inner.shutdown();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Concrete `sb_mcp::HubHooks` connecting `HubMcp` to `sb-scripts`, `sb-browser`,
/// `sb-hosts-hub`, `sb-core`, and `sb-drivers`.
pub struct AppMcpHooks {
    hub: Weak<Hub>,
    hosts: Arc<Hosts>,
    scripts: Arc<ScriptHost>,
    browser: Arc<AppBrowserHost>,
}

impl HubHooks for AppMcpHooks {
    fn script_call(&self, _ctx: &CallCtx, name: &str, args: &Map<String, Value>) -> Result<String, String> {
        self.scripts.tool_call(name, args)
    }

    fn script_start(&self, ctx: &CallCtx, args: &mut Map<String, Value>) -> Result<CallCtx, String> {
        let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let req = StartReq {
            title: s("title"),
            folder: s("folder"),
            host: s("host"),
            account: s("account"),
            goal: s("goal"),
            operator: s("operator"),
            agent: s("agent"),
            prompt: s("prompt"),
            mode: s("mode"),
            by: ctx.parent.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "dispatcher".into()),
        };
        let (out, _by) = self.scripts.filter_start(req)?;
        let set = |args: &mut Map<String, Value>, k: &str, v: String| {
            if !v.is_empty() {
                args.insert(k.into(), Value::String(v));
            }
        };
        set(args, "title", out.title);
        set(args, "host", out.host);
        set(args, "account", out.account);
        set(args, "goal", out.goal);
        set(args, "operator", out.operator);
        Ok(ctx.clone())
    }

    fn load_report(&self, host: &str) -> Result<String, String> {
        let Some(hub) = self.hub.upgrade() else {
            return Err("hub closed".into());
        };
        hub.load_report_for(host).map_err(|e| e.to_string())
    }

    fn host_rows(&self) -> Value {
        Value::Array(self.hosts.host_rows())
    }

    fn annotate(&self, a: &Arc<Agent>, args: &Map<String, Value>) -> Result<String, String> {
        a.annotate(args).map_err(|e| e.to_string())
    }

    fn browser_host(&self) -> Option<Arc<sb_browser::BrowserHost<u64>>> {
        Some(self.browser.inner.clone())
    }

    fn check_bin_on(&self, hub: &Arc<Hub>, on: &str, account: &str, prov: &str) -> Result<(), String> {
        sb_core::place::check_bin_on(hub, on, account, prov)
    }

    fn send_from(&self, _hub: &Arc<Hub>, a: &Arc<Agent>, text: &str, from: &str) {
        sb_drivers::lifecycle::send_from(a, text, from);
    }

    fn host_for(&self, on: &str) -> Option<Arc<dyn Host>> {
        Some(self.hosts.host_for(on))
    }
}

/// Concrete `sb_hosts_hub::HostFactory` for preset, SSH, and Docker hosts.
#[derive(Default)]
pub struct AppHostFactory {
    beginners: Mutex<HashMap<usize, Box<dyn FnOnce() + Send + Sync>>>,
}

impl HostFactory for AppHostFactory {
    fn preset_host(&self, c: &HostConfig) -> anyhow::Result<Arc<dyn Host>> {
        let data_dir = sb_platform::data_dir()?;
        let (target, cfg_path) = preset_config(&c.name, &c.preset, &c.workspace, &data_dir)?;
        let opts = vec!["-F".into(), cfg_path.to_string_lossy().into_owned()];
        let ssh = SSH::new(&c.name, &target, opts);
        let wake = preset_wake(&c.preset, &c.workspace);
        if !wake.is_empty() {
            ssh.set_wake(&wake);
        }
        let preset = c.preset.clone();
        let workspace = c.workspace.clone();
        ssh.set_explain(move || preset_state(&preset, &workspace));
        let host: Arc<dyn Host> = ssh.clone();
        let key = Arc::as_ptr(&host) as *const () as usize;
        self.beginners.lock().insert(key, Box::new(move || ssh.begin()));
        Ok(host)
    }

    fn ssh_host(&self, name: &str, target: &str, opts: &[String], wake: &str) -> Arc<dyn Host> {
        let ssh = SSH::new(name, target, opts.to_vec());
        if !wake.is_empty() {
            ssh.set_wake(wake);
        }
        let host: Arc<dyn Host> = ssh.clone();
        let key = Arc::as_ptr(&host) as *const () as usize;
        self.beginners.lock().insert(key, Box::new(move || ssh.begin()));
        host
    }

    fn with_helper(&self, base: Arc<dyn Host>, _c: &HostConfig) -> Arc<dyn Host> {
        // When cross-compiled switchboard-hostd helper binaries are bundled, this wraps `base`
        // with `sb_hostd::Host` using `helper::install_helper`. Without bundled helpers (or with
        // plain SSH), return the SSH transport directly (matching helper.go).
        base
    }

    fn container_host(&self, c: &HostConfig) -> anyhow::Result<Arc<dyn Host>> {
        let docker = docker_transport(c);
        let host: Arc<dyn Host> = docker.clone();
        let key = Arc::as_ptr(&host) as *const () as usize;
        self.beginners.lock().insert(key, Box::new(move || docker.begin()));
        Ok(host)
    }

    fn begin(&self, h: &Arc<dyn Host>) {
        let key = Arc::as_ptr(h) as *const () as usize;
        if let Some(f) = self.beginners.lock().remove(&key) {
            f();
        } else {
            h.reconnect();
        }
    }
}

/// Concrete `sb_hosts_hub::HostServices` forwarding hub up-calls.
pub struct AppHostServices;

impl HostServices for AppHostServices {
    fn refresh_branch(&self, a: &Arc<Agent>) {
        a.refresh_branch();
    }

    fn load_host_models(&self, hub: &Arc<Hub>, on: &str) {
        hub.load_host_models(on);
    }

    fn read_codex_limits(&self, hub: &Arc<Hub>, on: &str) {
        hub.read_codex_limits(on);
    }

    fn read_claude_limits(&self, hub: &Arc<Hub>, on: &str) {
        hub.read_claude_limits(on);
    }

    fn flush_reports(&self, hub: &Arc<Hub>) {
        hub.flush_reports();
    }

    fn is_claude_driver(&self, a: &AgentRef) -> bool {
        sb_drivers::driver::is_claude_driver(a)
    }

    fn load_of(&self, hub: &Arc<Hub>, on: &str) -> anyhow::Result<String> {
        hub.load_of(on).map(|l| l.to_string())
    }

    fn update_settings(&self, hub: &Arc<Hub>, f: &mut dyn FnMut(&mut Settings)) {
        hub.update_settings(f);
    }
}

/// Bridges `sb_update::Updater` to `sb_core::traits::Updater`.
pub struct AppUpdater {
    pub inner: sb_update::Updater,
}

impl AppUpdater {
    pub fn new(version: &str, dir: PathBuf) -> Arc<Self> {
        Arc::new(Self { inner: sb_update::Updater::new(version, dir) })
    }
}

impl Updater for AppUpdater {
    fn version(&self) -> String {
        self.inner.version.clone()
    }

    fn latest_tag(&self) -> anyhow::Result<String> {
        self.inner.latest_tag()
    }

    fn check_and_stage(&self, _progress: &dyn Fn(i64, i64)) -> anyhow::Result<String> {
        self.inner.check_and_stage()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Bundle of concrete subsystems wired onto a [`Hub`].
pub struct WiredHub {
    pub hub: Arc<Hub>,
    pub hosts: Arc<Hosts>,
    pub scripts: Arc<ScriptHost>,
    pub browser: Arc<AppBrowserHost>,
    pub mcp: Arc<HubMcp>,
}

/// Creates `Arc<Hub>`, installs concrete `sb-hosts-hub`, `sb-scripts`, `sb-browser`,
/// `sb-mcp` (`HubMcp` + `AppMcpHooks` + `SbHosts`), and `sb-drivers` (`AppDrivers` +
/// full `DriverHooks`), and runs `Hub::restore()`.
pub fn wire_hub(bins: std::collections::BTreeMap<String, String>, state_path: &str) -> anyhow::Result<WiredHub> {
    let hub = Hub::new(bins, state_path);

    let hosts = Hosts::new(
        &hub,
        Arc::new(Local::default()),
        Arc::new(AppHostFactory::default()),
        Arc::new(AppHostServices),
    );
    hub.install_hosts(hosts.clone());

    let scripts = Arc::new(ScriptHost::new(Arc::new(CoreHub::new(&hub)), state_path));
    hub.install_scripts(scripts.clone());

    let browser = AppBrowserHost::new(&hub);
    hub.install_browser(browser.clone());

    let mcp = HubMcp::start(&hub).map_err(|e| anyhow::anyhow!("start the dispatcher's tool server: {e}"))?;
    {
        let hosts_for_mcp = hosts.clone();
        mcp.set_hosts(Arc::new(SbHosts::new(move |on: &str| Some(hosts_for_mcp.host_for(on)))));
    }
    mcp.set_hooks(Arc::new(AppMcpHooks {
        hub: Arc::downgrade(&hub),
        hosts: hosts.clone(),
        scripts: scripts.clone(),
        browser: browser.clone(),
    }));
    {
        let mcp_args = mcp.clone();
        hub.dispatcher.mu.lock().extra_args = Some(Arc::new(move || mcp_args.dispatcher_mcp_args()));
    }

    // Wire all concrete DriverHooks into sb-drivers::Factory.
    let hooks = {
        let mcp_a = mcp.clone();
        let mcp_u = mcp.clone();
        let hub_inst = Arc::downgrade(&hub);
        let hub_cont = Arc::downgrade(&hub);
        let hosts_root = hosts.clone();
        let hosts_term = hosts.clone();
        let hub_done = Arc::downgrade(&hub);
        let hub_alert = Arc::downgrade(&hub);
        let hub_rep = Arc::downgrade(&hub);
        DriverHooks {
            mcp_args: Some(Arc::new(move |a: &Arc<Agent>| mcp_a.session_mcp_args(a))),
            mcp_url: Some(Arc::new(move |a: &Arc<Agent>| mcp_u.session_mcp_url(a))),
            session_instructions: Some(Arc::new(move |m: &Meta, has_mcp: bool| {
                hub_inst
                    .upgrade()
                    .map(|h| sb_mcp::hub::operator_block(&h, m, has_mcp))
                    .unwrap_or_default()
            })),
            dispatcher_prompt: sb_mcp::defs::dispatcher_prompt(),
            session_prompt: sb_mcp::defs::session_prompt(),
            is_container: Some(Arc::new(move |on: &str| {
                if on.is_empty() {
                    return false;
                }
                hub_cont.upgrade().is_some_and(|h| {
                    h.settings()
                        .host(on)
                        .is_some_and(|c| c.kind == "docker" || c.kind == "devcontainer")
                })
            })),
            runs_as_root: Some(Arc::new(move |on: &str| {
                let h = hosts_root.host_for(on);
                runs_as_root(h.as_ref())
            })),
            check_bin_remote: Some(Arc::new(|h: &Arc<Hub>, on: &str, acct: &str, prov: &str| {
                sb_core::place::check_bin_on(h, on, acct, prov).map_err(anyhow::Error::msg)
            })),
            claude_signed_in: Some(Arc::new(|h: &Arc<Hub>, m: &Meta| {
                sb_core::place::claude_signed_in(h, m).map_err(anyhow::Error::msg)
            })),
            terminal_cmd: Some(Arc::new(move |on: &str, cmd: &str| {
                hosts_term
                    .host_for(on)
                    .terminal(cmd)
                    .unwrap_or_else(|| crate::probe::ssh_terminal(on, cmd))
            })),
            on_changes_soon: None,
            on_done: Some(Arc::new(move |a: &Arc<Agent>| {
                if let Some(h) = hub_done.upgrade() {
                    h.done(a);
                }
            })),
            on_alert: Some(Arc::new(move |a: &Arc<Agent>| {
                if let Some(h) = hub_alert.upgrade() {
                    h.alert(a);
                }
            })),
            on_report: Some(Arc::new(move |a: &Arc<Agent>, what: &str| {
                if let Some(h) = hub_rep.upgrade() {
                    h.report(a, what);
                }
            })),
        }
    };
    hub.install_drivers(Arc::new(AppDrivers::with_hooks(&hub, hooks)));

    hub.restore();
    Ok(WiredHub { hub, hosts, scripts, browser, mcp })
}

/// Go's `(h *Hub) openLink(raw string)` (link.go): parses an install link, stores it on
/// `HubInner::link`, and notifies all views via `ViewSink::show_link`.
pub fn open_link(hub: &Arc<Hub>, raw: &str) {
    let Ok(parsed) = crate::link::parse_install_link(raw) else {
        return;
    };
    {
        let mut inner = hub.mu.lock();
        inner.link = Some(InstallLink { kind: parsed.kind.clone(), id: parsed.id.clone() });
    }
    hub.each(|v| v.show_link(&parsed.kind, &parsed.id));
}

/// Go's `relaunchArgs` (main.go): strips any switchboard:// link argument before relaunch.
pub fn relaunch_args(args: &[String]) -> Vec<String> {
    args.iter()
        .filter(|a| crate::link::link_arg(&[(*a).clone()]).is_empty())
        .cloned()
        .collect()
}

/// Go's `installedButNotStarted.Error()` (main.go).
pub fn installed_but_not_started(tag: &str, err: &dyn std::fmt::Display) -> String {
    let p = sb_platform::log_path();
    let where_str = if !p.as_os_str().is_empty() {
        format!(" Its log is at {}.", p.display())
    } else {
        String::new()
    };
    format!(
        "Switchboard {} is installed, but {err}.{where_str} Quit Switchboard and open it again",
        tag.trim_start_matches('v')
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn wire_hub_installs_all_subsystems_and_runs_demo() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        let wired = wire_hub(BTreeMap::new(), state.to_str().unwrap()).unwrap();
        assert!(wired.hub.mcp().is_some());
        assert!(wired.hub.browser().is_some());
        assert!(wired.hub.hosts().as_any().downcast_ref::<Hosts>().is_some());
        assert!(wired.hub.scripts().as_any().downcast_ref::<ScriptHost>().is_some());
        assert!(wired.mcp.server.base().starts_with("http://127.0.0.1:"));

        // Real ClaudeDriver when not in demo mode; DemoDriver in demo mode.
        assert!(wired.hub.driver_for("claude", false).as_any().is::<sb_drivers::ClaudeDriver>());

        // Concrete HubHooks are active (host_rows returns local host row, browser_host and scripts wired).
        let hooks = wired.mcp.hooks();
        assert!(hooks.browser_host().is_some());
        assert!(hooks.host_rows().as_array().is_some_and(|a| !a.is_empty()));
        let guide = hooks.script_call(&CallCtx::default(), "get_script_api", &Map::new()).unwrap();
        assert!(guide.contains("sb/on"), "unexpected script guide: {guide}");

        wired.hub.sample.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::demo::run_demo(&wired.hub, 7);
        assert!(wired.hub.driver_for("claude", false).as_any().is::<DemoDriver>());
        assert_eq!(wired.hub.agents().len(), 8);

        open_link(&wired.hub, "switchboard://install?theme=amber");
        let link = wired.hub.mu.lock().link.clone().unwrap();
        assert_eq!(link.kind, "theme");
        assert_eq!(link.id, "amber");

        wired.browser.shutdown();
        wired.hosts.registry.close_all();
    }

    #[test]
    fn relaunch_args_drops_install_links() {
        let args = vec![
            "-addr".into(),
            ":8790".into(),
            "switchboard://install?theme=amber".into(),
        ];
        assert_eq!(relaunch_args(&args), vec!["-addr", ":8790"]);
    }
}
