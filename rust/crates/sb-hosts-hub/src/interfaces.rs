//! The traits sb-hosts-hub needs from code that is not published yet (see INTERFACES.md).
//!
//! Everything already on master is used directly: `sb_core::{Hub, Agent, Settings, Meta,
//! HostConfig, RepoMap, Account, PendingCleanup, Limits, Login}`, `sb_core::accounts`,
//! `sb_core::presets`, `sb_core::providers`, `sb_repo::{Direct, transport}`, and the
//! `sb_hosts::Host` transport. Only behaviour that lives in Go files owned by other workers
//! (helper.go, container.go, presets.go's hub half, adopt.go, claude.go, changes.go,
//! models.go, usage readers, the view) is reached through these traits. The application
//! (`switchboard` binary) implements them and passes them to [`crate::Hosts::new`].

use sb_core::types::{HostConfig, Meta, Settings};
use sb_core::{Agent, AgentInner, Hub};
use sb_hosts::{Ctx, Host};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Builds connections for a [`HostConfig`] (Go `makeHost`'s callees). sb-hosts-hub owns
/// the dispatch (`makeHost`: preset, ssh, docker/devcontainer, unknown kind) and the
/// registry bookkeeping; the factory only constructs transports.
pub trait HostFactory: Send + Sync {
    /// Go `h.makePresetHost(c)` (presets.go): a Codespaces/Coder/… host. Called whenever
    /// `c.preset` is set, before looking at `c.kind`.
    fn preset_host(&self, c: &HostConfig) -> anyhow::Result<Arc<dyn Host>>;
    /// Go `host.NewSSH(name, target, opts)` followed by `s.Wake = wake`.
    fn ssh_host(&self, name: &str, target: &str, opts: &[String], wake: &str) -> Arc<dyn Host>;
    /// Go `h.withHelper(base, c)` (helper.go): wrap an ssh transport in the hostd helper
    /// client unless `c.plain_ssh`; return `base` unchanged when no helper is used.
    fn with_helper(&self, base: Arc<dyn Host>, c: &HostConfig) -> Arc<dyn Host>;
    /// Go `h.containerHost(c)` (container.go) for kinds `docker` and `devcontainer`.
    fn container_host(&self, c: &HostConfig) -> anyhow::Result<Arc<dyn Host>>;
    /// Go `next.Inherit(prev)` (hostd): a new helper client takes over the processes of the
    /// one it replaces. Only called when both `as_hostd()` are `Some` and differ.
    fn inherit(&self, next: &Arc<dyn Host>, prev: &Arc<dyn Host>) {
        let _ = (next, prev);
    }
    /// Go `if b, ok := hh.(interface{ Begin() }); ok { b.Begin() }`: start connecting a
    /// freshly registered host, after its state watcher is installed.
    fn begin(&self, h: &Arc<dyn Host>) {
        let _ = h;
    }
}

/// Hub up-calls into code owned elsewhere. Every method has a default so an application
/// can wire them one at a time; defaults do nothing, report nothing, or fail as noted.
#[allow(unused_variables)]
pub trait HostServices: Send + Sync {
    // ---- reconnect fan-out (hosts.go `reconnected`)

    /// Go `a.refreshBranch()` (agent.go): re-read the session's branch.
    fn refresh_branch(&self, a: &Arc<Agent>) {}
    /// Go `h.refreshChanges(a)` (changes.go): recompute the changes panel.
    fn refresh_changes(&self, hub: &Arc<Hub>, a: &Arc<Agent>) {}
    /// Go `h.checkDispatcher()` (dispatcher.go).
    fn check_dispatcher(&self, hub: &Arc<Hub>) {}
    /// Go `h.loadHostModels(on)` (models.go).
    fn load_host_models(&self, hub: &Arc<Hub>, on: &str) {}
    /// Go `h.readCodexLimits(on)` (codex_usage.go).
    fn read_codex_limits(&self, hub: &Arc<Hub>, on: &str) {}
    /// Go `h.readClaudeLimits(on)` (claude_usage.go).
    fn read_claude_limits(&self, hub: &Arc<Hub>, on: &str) {}
    /// Go `v.confirmReconnect(on, list)` on any open view: ask whether to resume the
    /// sessions a dropped connection interrupted (`list` is never empty). The view calls
    /// [`crate::Hosts::resume_dropped`] with the user's pick.
    fn confirm_reconnect(&self, hub: &Arc<Hub>, on: &str, list: Vec<Arc<Agent>>) {}
    /// Go `h.flushReports()` (hub.go): deliver `HubInner::reports` to the dispatcher.
    fn flush_reports(&self, hub: &Arc<Hub>) {}

    // ---- lateHistory (hosts.go) — claude driver pieces (sb-drivers)

    /// Go `_, ok := a.drv.(claudeDriver)`.
    fn is_claude_driver(&self, a: &Arc<Agent>) -> bool {
        false
    }
    /// Go `claudeTranscript(h, m)`: the session's transcript bytes.
    fn claude_transcript(&self, hub: &Arc<Hub>, m: &Meta) -> anyhow::Result<Vec<u8>> {
        anyhow::bail!("no claude driver installed")
    }
    /// Go `claudeReplay(a, b)`, called with `a.mu` held.
    fn claude_replay(&self, a: &mut AgentInner, transcript: &[u8]) {}

    // ---- host rows

    /// Go `h.loadOf(on)` then `sys.Load.String()` (sessionload.go). Errors show as "".
    fn load_of(&self, hub: &Arc<Hub>, on: &str) -> anyhow::Result<String> {
        anyhow::bail!("load unavailable")
    }

    // ---- settings

    /// Go `h.UpdateSettings(fn)` (hub.go) minus its `applyHosts` step, which
    /// [`crate::Hosts::update_settings`] does. The default mutates `HubInner::settings`,
    /// fixes the dispatcher place, saves, and tells every view.
    fn update_settings(&self, hub: &Arc<Hub>, f: &mut dyn FnMut(&mut Settings)) {
        {
            let mut i = hub.mu.lock();
            f(&mut i.settings);
            sb_core::hub::fix_dispatcher_place(&mut i.settings);
        }
        hub.save();
        hub.each(|v| v.settings_changed());
    }

    // ---- hostqueue.go `endProc` (adopt.go)

    /// Go `h.endWithoutHelper(on, ref)`: end a process on a connected host that runs no
    /// helper. Return an error containing [`crate::NoHelper`] when it cannot be reached
    /// that way, so the cleanup waits for the host to come back.
    fn end_without_helper(&self, hub: &Arc<Hub>, on: &str, reference: &str) -> anyhow::Result<()> {
        Err(anyhow::Error::new(crate::NoHelper))
    }
    /// Go `h.oldHelper(ctx, cur, build)`: dial the helper of an older build still holding
    /// processes. The returned host must answer `as_hostd()`.
    fn old_helper(&self, hub: &Arc<Hub>, ctx: &Ctx, cur: &Arc<dyn Host>, build: &str) -> anyhow::Result<Arc<dyn Host>> {
        Err(anyhow::Error::new(crate::NoHelper))
    }
    /// Go `h.closeOldHelper(old)`.
    fn close_old_helper(&self, hub: &Arc<Hub>, old: Arc<dyn Host>) {}

    // ---- sb_core::traits::HostsHub calls implemented elsewhere

    /// Go `h.adopt(a)` (adopt.go).
    fn adopt(&self, hub: &Arc<Hub>, a: &Arc<Agent>) {}
    /// Go `h.keepsRunning(m)` (helper.go).
    fn keeps_running(&self, hub: &Arc<Hub>, m: &Meta) -> bool {
        false
    }
    /// Go `h.detachKept(kept)` (helper.go).
    fn detach_kept(&self, hub: &Arc<Hub>, kept: &BTreeSet<String>) {}

    /// Go `log.Printf`.
    fn log(&self, msg: &str) {
        eprintln!("{msg}");
    }
}

/// [`HostServices`] with every default; for tests and a bare start-up.
pub struct NoServices;
impl HostServices for NoServices {}
