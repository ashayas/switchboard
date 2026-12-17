//! Up-call traits: how sb-core reaches crates above it. The `switchboard` binary
//! installs implementations at start-up (see `Hub::install_*` in hub.rs).
//!
//! Every method has a no-op default so a crate can implement only what it supports
//! today; `as_any` lets the owner crate downcast back to its concrete type.

use crate::agent::Agent;
use crate::types::{Cue, Image, Pending, PrDraft};
use serde_json::Value;
use std::any::Any;
use std::sync::Arc;

pub type AgentRef = Arc<Agent>;

/// Go `driver` (agent.go): one per provider (claude, codex, gemini, cloud, demo).
pub trait Driver: Send + Sync {
    /// Start the agent process. Go `launch(a) (*proc, error)`.
    fn launch(&self, a: &AgentRef) -> anyhow::Result<Arc<crate::proc::Proc>>;
    fn send(&self, a: &AgentRef, text: &str, imgs: &[Image]) -> anyhow::Result<()>;
    fn interrupt(&self, a: &AgentRef);
    #[allow(clippy::too_many_arguments)]
    fn answer(
        &self,
        a: &AgentRef,
        p: &Arc<Pending>,
        allow: bool,
        always: bool,
        answers: &std::collections::BTreeMap<String, String>,
        reason: &str,
    );
    fn set_mode(&self, a: &AgentRef, mode: &str);
    fn set_effort(&self, a: &AgentRef, effort: &str);
    /// Replay the transcript from disk into the agent (Go `history`).
    fn history(&self, a: &AgentRef);
    /// Go's optional `steerer` interface: true if messages can be sent mid-turn.
    fn steers_mid_turn(&self) -> bool {
        false
    }
    fn as_any(&self) -> &dyn Any;
}

/// Picks the driver for a provider name ("" = claude, "codex", "gemini", "cloud", "demo").
/// Go `driverFor`. Installed by sb-drivers via `Hub::install_drivers`.
#[allow(unused_variables)]
pub trait DriverFactory: Send + Sync {
    fn driver_for(&self, provider: &str, cloud: bool, demo: bool) -> Arc<dyn Driver>;
    /// Go `h.cloudSend(a, text)` (cloud.go).
    fn cloud_send(&self, a: &AgentRef, text: &str) -> anyhow::Result<()> {
        anyhow::bail!("cloud driver not installed")
    }
    /// Go `a.restoreCloud()` (cloud_claude.go).
    fn restore_cloud(&self, a: &AgentRef) {}
}

/// Go `*View`: what a window gets told. Implemented by sb-ui.
#[allow(unused_variables)]
pub trait ViewSink: Send + Sync {
    fn agent_added(&self, a: &AgentRef) {}
    fn agent_removed(&self, a: &AgentRef) {}
    fn agent_changed(&self, a: &AgentRef) {}
    fn archived_changed(&self) {}
    fn cue(&self, a: &AgentRef, kind: Cue) {}
    fn goals_changed(&self) {}
    fn hosts_changed(&self) {}
    fn limits_changed(&self) {}
    fn settings_changed(&self) {}
    fn update_changed(&self) {}
    fn update_progress(&self, tag: &str, got: i64, total: i64) {}
    fn restart_failed(&self, err: &str) {}
    fn changes_ready(&self, a: &AgentRef) {}
    fn show_link(&self, kind: &str, id: &str) {}
    /// Returns false if the view could not open it.
    fn open_report(&self, said: &str) -> bool {
        false
    }
    /// True if this view is a native desktop window (Go `v.native`).
    fn is_native(&self) -> bool {
        false
    }
    /// Post an OS notification if the native window is not focused (Go `Hub.postOS`).
    fn notify_if_unfocused(&self, title: &str, body: &str) {}
    fn as_any(&self) -> &dyn Any;
}

/// Go `*scriptHost` (sb-scripts). Methods sb-core calls; UI-facing ones go through `as_any`.
#[allow(unused_variables)]
pub trait ScriptHost: Send + Sync {
    /// Fire a script event. `extra` mirrors Go's `map[string]any` (keywords as `{"kw": name}`).
    fn event(&self, name: &str, a: Option<&AgentRef>, extra: Option<serde_json::Map<String, Value>>) {}
    fn touch(&self, a: &AgentRef) {}
    fn turn_ended(&self, a: &AgentRef) {}
    /// Go `rewrite`: may change an outgoing message.
    fn rewrite(&self, a: &AgentRef, text: &str, from: &str) -> String {
        text.to_string()
    }
    /// Go `reportLine`: (line, keep).
    fn report_line(&self, a: &AgentRef, line: &str) -> (String, bool) {
        (line.to_string(), true)
    }
    fn has(&self, kind: &str, name: &str) -> bool {
        false
    }
    /// Go `screenAsk`: non-empty = denied with this reason.
    fn screen_ask(&self, a: &AgentRef, p: &Arc<Pending>) -> String {
        String::new()
    }
    /// Go `notifyFilter`: (title, body, show).
    fn notify_filter(&self, event: &str, a: Option<&AgentRef>, title: &str, body: &str) -> (String, String, bool) {
        (title.to_string(), body.to_string(), true)
    }
    fn pr_draft(&self, a: &AgentRef, d: PrDraft) -> PrDraft {
        d
    }
    fn finish_check(&self, a: &AgentRef, step: &str, files: &[String]) -> anyhow::Result<()> {
        Ok(())
    }
    fn pick_sprite(&self, a: &AgentRef, name: &str, pool: &[String]) -> String {
        name.to_string()
    }
    fn prompt_note(&self) -> String {
        String::new()
    }
    fn turn_on(&self) {}
    fn poll(&self) {}
    fn set_problem(&self, text: &str) {}
    fn banner(&self) -> String {
        String::new()
    }
    fn ignore_repo(&self, key: &str, hash: &str) {}
    fn as_any(&self) -> &dyn Any;
}

/// Go `*mcpServer` (sb-mcp).
#[allow(unused_variables)]
pub trait McpServer: Send + Sync {
    fn forget(&self, a: &AgentRef) {}
    /// Go `h.mcpToken(a)`: the per-session token handed to the agent process.
    fn token(&self, a: &AgentRef) -> String {
        String::new()
    }
    /// Go `h.pickDispatcher()` (dispatcher_host.go).
    fn pick_dispatcher(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// Go `h.placeDispatcher()` (dispatcher_host.go).
    fn place_dispatcher(&self) {}
    /// Go `a.noteToolChanges()` (tool_versions.go).
    fn note_tool_changes(&self, a: &AgentRef) -> bool {
        false
    }
    fn as_any(&self) -> &dyn Any;
}

/// Go `*browserHost` (sb-browser).
#[allow(unused_variables)]
pub trait BrowserHost: Send + Sync {
    fn close(&self, a: &AgentRef) {}
    fn shutdown(&self) {}
    fn as_any(&self) -> &dyn Any;
}

/// Go `update.Updater` (sb-update), as far as the hub uses it.
#[allow(unused_variables)]
pub trait Updater: Send + Sync {
    fn version(&self) -> String;
    fn ready_tag(&self) -> String {
        String::new()
    }
    fn latest_tag(&self) -> anyhow::Result<String>;
    /// Download and stage the latest release if newer; `progress(got, total)`.
    fn check_and_stage(&self, progress: &dyn Fn(i64, i64)) -> anyhow::Result<String>;
    fn as_any(&self) -> &dyn Any;
}

/// Hooks for repo change tracking, checkout checkpoints, and shell tracking
/// (`changes.go`, `work.go`, `shell.go`) installed by higher crates.
#[allow(unused_variables)]
pub trait ChangesHost: Send + Sync {
    fn refresh_changes(&self, a: &AgentRef) {}
    /// Called with `a.mu` held; schedule recomputation asynchronously (do not lock `a.mu` inline).
    fn changes_soon(&self, a: &AgentRef) {}
    fn forget_changes(&self, a: &AgentRef) {}
    fn note_edits(&self, a: &AgentRef, paths: Vec<String>) {}
    fn checkout_bump(&self, m: &crate::types::Meta) -> Option<u64> {
        None
    }
    fn checkout_settle(&self, m: &crate::types::Meta, seq: u64, cp: &str) {}
    fn shell_start(&self, a: &AgentRef, id: &str, summary: &str) {}
    fn shell_end(&self, a: &AgentRef, id: &str) {}
    fn shell_drop(&self, a: &AgentRef) {}
    fn as_any(&self) -> &dyn Any;
}

/// Default no-op `ChangesHost`.
pub struct NoChanges;
impl ChangesHost for NoChanges {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------------------------------------------------------------- hosts

// Host transport types come from sb-hosts (Gemini team).
pub use sb_hosts::{Cmd as HostCmd, CmdResult as HostResult, Host as HostApi, Proc as HostProc, Spec as HostSpec, State as HostState};

/// Hub-level host logic from hosts.go/hostqueue.go/hostpath.go that sb-core calls
/// (owned by Gemini's `sb-hosts-hub`, which sits above sb-core). Installed at start-up;
/// the defaults treat everything as the local machine.
#[allow(unused_variables)]
pub trait HostsHub: Send + Sync {
    /// Go `h.hostFor(name)`.
    fn host_for(&self, name: &str) -> Option<Arc<dyn HostApi>> {
        None
    }
    /// Go `hostState(name)`.
    fn host_state(&self, name: &str) -> HostState {
        HostState::Connected
    }
    /// Go `h.queueOnHost(name, fn)`: run once the host connects.
    fn queue_on_host(&self, name: &str, f: Box<dyn FnOnce() + Send>) {
        f()
    }
    /// Go `h.queueCleanupLoaded(c)`: start retrying a cleanup loaded from state.json.
    fn cleanup_loaded(&self, c: &crate::types::PendingCleanup) {}
    /// Go `hp.(interface{ Ref() string })`: the helper's id for a remote process.
    fn proc_ref(&self, p: &Arc<dyn HostProc>) -> Option<String> {
        None
    }
    /// Go `hp.(interface{ Reaped() bool })`.
    fn proc_reaped(&self, p: &Arc<dyn HostProc>) -> bool {
        false
    }
    /// Go `h.sessionEnv(m)`: account environment for a session's process.
    fn session_env(&self, m: &crate::types::Meta) -> Vec<String> {
        Vec::new()
    }
    /// Go `suspended(name)`.
    fn suspended(&self, name: &str) -> bool {
        false
    }
    /// Go `h.wakeIdle(name)`.
    fn wake_idle(&self, name: &str) {}
    /// Go `h.adopt(a)`: reattach a session still running on a host.
    fn adopt(&self, a: &AgentRef) {}
    /// Go `h.lateHistory(a)`.
    fn late_history(&self, a: &AgentRef) {}
    /// Go `h.applyHosts()`.
    fn apply_hosts(&self) {}
    /// Go `h.keepsRunning(m)`.
    fn keeps_running(&self, m: &crate::types::Meta) -> bool {
        false
    }
    /// Go `h.detachKept(kept)`.
    fn detach_kept(&self, kept: &std::collections::BTreeSet<String>) {}
    /// Go `hostLabel(name)`.
    fn host_label(&self, name: &str) -> String {
        if name.is_empty() {
            crate::types::HERE.into()
        } else {
            name.to_string()
        }
    }
    /// Go `h.hostReady(on)` (place.go): nil if host is connected, else an error.
    fn host_ready(&self, name: &str) -> anyhow::Result<()> {
        if name.is_empty() || self.host_state(name) == HostState::Connected {
            Ok(())
        } else {
            anyhow::bail!("host {name} is {}", self.host_state(name))
        }
    }
    /// Close every configured host (Go `host.Closer` loop in StopAll).
    fn close_all(&self) {}
    fn as_any(&self) -> &dyn Any;
}

/// Default `HostsHub` used until sb-hosts-hub installs the real one.
pub struct LocalOnly;
impl HostsHub for LocalOnly {
    fn as_any(&self) -> &dyn Any {
        self
    }
}
