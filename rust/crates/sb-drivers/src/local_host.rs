//! Local host bridge backed by `sb_hosts::local::Local`.
//!
//! Used directly when `Hub` has no `sb-hosts-hub` installed (e.g. local-only runs and tests)
//! and as a fallback in `start_agent_proc` when `m.host.is_empty()` and `hub.hosts().host_for("")`
//! is `None`.

use sb_core::agent::Agent;
use sb_core::hub::Hub;
use sb_core::proc::{gap_note, Proc};
use sb_core::traits::{HostApi, HostCmd, HostResult, HostSpec, HostState, HostsHub};
use sb_core::types::Meta;
use sb_hosts::{local::Local, Ctx};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Local `HostsHub` implementation backed by `sb_hosts::local::Local`.
pub struct LocalHosts {
    hub: std::sync::Weak<Hub>,
    local: Arc<Local>,
}

impl LocalHosts {
    pub fn new(hub: &Arc<Hub>) -> Arc<LocalHosts> {
        Arc::new(LocalHosts { hub: Arc::downgrade(hub), local: Arc::new(Local::new()) })
    }
}

impl HostsHub for LocalHosts {
    fn host_for(&self, name: &str) -> Option<Arc<dyn HostApi>> {
        if name.is_empty() {
            Some(self.local.clone())
        } else {
            None
        }
    }

    fn host_state(&self, name: &str) -> HostState {
        if name.is_empty() {
            HostState::Connected
        } else {
            HostState::Unreachable
        }
    }

    fn session_env(&self, m: &Meta) -> Vec<String> {
        let Some(hub) = self.hub.upgrade() else { return Vec::new() };
        let set = hub.settings();
        sb_core::accounts::account_env(set.accounts_on(&m.host), &m.account, sb_core::accounts::expand_home)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Run a `HostCmd` on the local machine via `sb_hosts::local::Local`.
pub fn run_local_cmd(c: HostCmd) -> anyhow::Result<HostResult> {
    let ctx = if !c.timeout.is_zero() {
        Ctx::background().with_timeout(c.timeout)
    } else {
        Ctx::background()
    };
    Ok(Local::new().run(&ctx, c)?)
}

/// Go `host.Output` on the local machine via `sb_hosts::output`.
pub fn output_local_cmd(c: HostCmd) -> anyhow::Result<Vec<u8>> {
    let ctx = if !c.timeout.is_zero() {
        Ctx::background().with_timeout(c.timeout)
    } else {
        Ctx::background()
    };
    Ok(sb_hosts::output(&ctx, &Local::new(), c)?)
}

/// Go `Hub.bin(provider)` / `Hub.binFor(host, provider)`.
pub fn hub_bin(hub: &Hub, host: &str, provider: &str) -> String {
    let p = if provider.is_empty() { "claude" } else { provider };
    if !host.is_empty() {
        return p.to_string();
    }
    let bins: HashMap<String, String> = hub.bins.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    sb_core::providers::resolve_bin(&bins, p)
}

/// Go `checkBin(h, provider)`: verifies the local binary is executable / on PATH.
pub fn check_bin_local(hub: &Hub, provider: &str) -> anyhow::Result<()> {
    let p = if provider.is_empty() { "claude" } else { provider };
    let b = hub_bin(hub, "", p);
    if sb_core::providers::look_path(&b).is_none() {
        anyhow::bail!(
            "{} is not installed: {} is not on PATH. Install it with `{}` in a terminal, then send again",
            sb_core::providers::provider_name(p),
            p,
            sb_core::providers::install_command(p, sb_core::providers::goos())
        );
    }
    Ok(())
}

/// Starts an agent process through the installed `HostsHub` if present, or falls
/// back to `sb_hosts::local::Local` when `m.host.is_empty()` and the hub still has `LocalOnly`.
pub fn start_agent_proc(
    a: &Arc<Agent>,
    bin: &str,
    args: &[String],
    on_line: Arc<dyn Fn(&Arc<Proc>, &[u8]) + Send + Sync>,
) -> anyhow::Result<Arc<Proc>> {
    let hub = a.hub().ok_or_else(|| anyhow::anyhow!("no hub"))?;
    let m = a.mu.lock().meta.clone();
    let hh = hub.hosts();
    if hh.host_for(&m.host).is_some() {
        return sb_core::proc::start_proc(a, bin, args, on_line);
    }
    if !m.host.is_empty() {
        anyhow::bail!("{}: host unreachable", m.host);
    }
    let p = Arc::new(Proc::new(""));
    let mut argv = vec![bin.to_string()];
    argv.extend(args.iter().cloned());
    let env = {
        let set = hub.settings();
        sb_core::accounts::account_env(set.accounts_on(""), &m.account, sb_core::accounts::expand_home)
    };
    let low = !Arc::ptr_eq(a, &hub.dispatcher) && hub.settings().low_on("");
    let note = hub.mcp().map(|x| x.token(a)).unwrap_or_default();
    let spec = HostSpec { argv, dir: m.cwd.clone(), env, low, key: m.id.clone(), note };
    let (pw, aw) = (Arc::downgrade(&p), Arc::downgrade(a));
    let hp = Local::new()
        .start(
            spec,
            Box::new(move |line: &[u8]| {
                let (Some(p), Some(a)) = (pw.upgrade(), aw.upgrade()) else { return };
                if line.is_empty() {
                    gap_note(&a);
                } else {
                    on_line(&p, line);
                }
            }),
        )
        .map_err(|e| anyhow::anyhow!("start {bin}: {e}"))?;
    let _ = p.hp.set(hp.clone());
    p.ready.close();
    let (p2, a2) = (p.clone(), a.clone());
    std::thread::spawn(move || {
        let _ = hp.done().recv();
        let err = hp.err().map(|e| e.to_string());
        p2.lost.store(hp.lost(), Ordering::SeqCst);
        p2.reaped.store(false, Ordering::SeqCst);
        p2.done.close();
        crate::lifecycle::exited(&a2, &p2, err);
    });
    Ok(p)
}
