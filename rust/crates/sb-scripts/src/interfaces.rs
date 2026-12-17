//! Up-call traits: everything `sb-scripts` asks of the hub, the agents and the
//! views that `sb-core` does not publish yet. See `INTERFACES.md`.
//!
//! Types that live in `sb-core` (`Agent`, `Snapshot`, `Meta`, `Settings`,
//! `State`, `Limits`, `RepoScriptOK`, `PrDraft`, `Pending`) are used directly;
//! nothing here duplicates them. The binary (or [`crate::core_hub::CoreHub`])
//! implements [`ScriptHub`] over `Arc<sb_core::Hub>`; tests implement it with a mock.

use std::collections::BTreeMap;
use std::sync::Arc;

use sb_core::traits::AgentRef;
use sb_core::{Limits, Settings, Snapshot};
use serde_json::{Map as JsonMap, Value as Json};

/// Go `tileFlag` (overlap.go): one small label on a tile. Stand-in until the UI
/// crate publishes its own type; `sb-scripts` only produces `color`, `tip` and `text`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TileFlag {
    pub glyph: String,
    pub color: String,
    pub tip: String,
    pub text: String,
}

/// What `sb/view` reports about a window (Go reads these on the UI thread).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewInfo {
    pub columns: i64,
    pub goal: String,
    pub project: String,
    pub host: String,
    /// The selected session's id, "" for none or the dispatcher.
    pub selected: String,
    /// The open (focused) session's id, "" for none or the dispatcher.
    pub open: String,
}

/// Go `*View`, as far as scripts use it. Every method is called from a script
/// thread: implementations hop to their UI thread (Go `v.s.Update`).
#[allow(unused_variables)]
pub trait ScriptView: Send + Sync {
    /// Go `v.native`: the main window wins `mainView`.
    fn is_native(&self) -> bool {
        false
    }
    /// Go `v.toast(text)`.
    fn toast(&self, text: &str) {}
    /// Go `v.target()` read on the UI thread, waiting at most 300ms (None on timeout).
    fn target(&self) -> Option<AgentRef> {
        None
    }
    /// The fields of `sb/view`, read on the UI thread, waiting at most 300ms.
    fn view_info(&self) -> Option<ViewInfo> {
        None
    }
    /// Go `uiDo(v, h, act)`: run an interface action (`sb/act`).
    fn ui_do(&self, act: sb_uiscript::Action) {}
    /// Go `publish`'s per-view work: `bindScriptKeys`, `drawBar`, `loadUI`/`applyUI`
    /// and refreshing an open Settings window.
    fn scripts_changed(&self) {}
    /// Go `v.drawBar` (the banner changed).
    fn draw_bar(&self) {}
    /// Go `v.agentChanged(a)` (a badge changed).
    fn agent_changed(&self, a: &AgentRef) {}
}

/// Go `hostState(name)` for `sb/hosts`, already lowercased (`connected`, `offline` …).
pub type HostStateName = String;

/// Everything the script engine calls on Go's `*Hub` (and a few package-level
/// helpers that need hub state). Defaults are what a hub without that feature
/// would do, so a mock only implements what a test needs.
#[allow(unused_variables)]
pub trait ScriptHub: Send + Sync {
    // ------------------------------------------------------------ reading
    /// Go `h.Agents()`: the sessions on the wall (the dispatcher is not one).
    fn agents(&self) -> Vec<AgentRef>;
    /// Go `h.Archived()`.
    fn archived(&self) -> Vec<AgentRef> {
        Vec::new()
    }
    /// Go `h.Settings()`.
    fn settings(&self) -> Settings;
    /// Go `h.Dispatcher`.
    fn dispatcher(&self) -> Option<AgentRef> {
        None
    }
    /// Go `h.GoalDone(name)`.
    fn goal_done(&self, goal: &str) -> bool {
        false
    }
    /// Go `h.Limits()`, keyed like Go (`provider` or `provider/account`).
    fn limits(&self) -> BTreeMap<String, Limits> {
        BTreeMap::new()
    }
    /// Go `hostLabel("")`: what this machine is called.
    fn here_label(&self) -> String {
        crate::util::HERE.to_string()
    }
    /// Go `strings.ToLower(hostState(name).String())`.
    fn host_state(&self, name: &str) -> HostStateName {
        "unknown".to_string()
    }
    /// Go `repoRoot(on, folder)`: the main checkout that holds `folder`, or "".
    fn repo_root(&self, host: &str, folder: &str) -> String {
        String::new()
    }
    /// Go `hosts.get(host).ReadFile(ctx, joinOn(host, root, name), limit)` with a
    /// 5 second timeout. `Ok(None)` is `host.ErrNotExist`.
    fn read_repo_file(&self, host: &str, root: &str, name: &str, limit: usize) -> Result<Option<Vec<u8>>, String> {
        Err("hosts are not available".to_string())
    }
    /// Go `uiData(h, uiViewState{Columns: 3, Width: 1400})`, used to dry-run slots.
    fn ui_data(&self) -> JsonMap<String, Json> {
        JsonMap::new()
    }
    /// Go `unseen(s)`: new messages since the user last looked.
    fn unseen(&self, s: &Snapshot) -> bool {
        false
    }
    /// Go `reachable(a)`: an error when the session's host is unreachable.
    fn reachable(&self, a: &AgentRef) -> Result<(), String> {
        Ok(())
    }
    /// Go `a.reflecting()`: the session is writing its end-of-session notes.
    fn reflecting(&self, a: &AgentRef) -> bool {
        false
    }
    /// Go `themeNames(h.Settings())`.
    fn theme_names(&self) -> Vec<String> {
        let s = self.settings();
        sb_core::style::theme_names(s.themes.keys())
    }

    // ------------------------------------------------------------ crash guard (hub.go fields)
    /// Go `(h.scriptsOff, h.scriptStarts)`.
    fn script_boot(&self) -> (bool, i64) {
        (false, 0)
    }
    /// Sets `h.scriptsOff, h.scriptStarts` and saves state (Go `h.save()`).
    fn set_script_boot(&self, off: bool, starts: i64) {}

    // ------------------------------------------------------------ views
    /// Go `h.each`: every open window.
    fn views(&self) -> Vec<Arc<dyn ScriptView>> {
        Vec::new()
    }
    /// Go `h.mainView()`: the native window, else any window.
    fn main_view(&self) -> Option<Arc<dyn ScriptView>> {
        let all = self.views();
        all.iter().find(|v| v.is_native()).cloned().or_else(|| all.last().cloned())
    }

    // ------------------------------------------------------------ acting
    /// Go `h.UpdateSettings(f)`.
    fn update_settings(&self, f: Box<dyn FnOnce(&mut Settings) + Send>) {}
    /// Go `h.UseUI(func(s) { s.Interface = name })`.
    fn use_ui(&self, name: &str) {}
    /// Go `a.SendFrom(text, origin)`.
    fn send_from(&self, a: &AgentRef, text: &str, origin: &str) {}
    /// Go `a.Stop()`.
    fn stop(&self, a: &AgentRef) {}
    /// Go `a.Interrupt()`.
    fn interrupt(&self, a: &AgentRef) {}
    /// Go `h.Rename(a, title)`.
    fn rename(&self, a: &AgentRef, title: &str) {}
    /// Go `h.Archive(a)`.
    fn archive(&self, a: &AgentRef) {}
    /// Go `h.SetGoalDone(goal, done, byUser)`.
    fn set_goal_done(&self, goal: &str, done: bool, by_user: bool) {}
    /// Go `h.report(a, text)`: tell the dispatcher about a session it or a script started.
    fn report(&self, a: &AgentRef, text: &str) {}
    /// Go `h.postOS(title, body)`: a system notification.
    fn post_os(&self, title: &str, body: &str) {}
    /// Go `m.callCtx(withOnAgent(withScriptParent(ctx, parent), on_agent), "start_session", args)`.
    /// `on_agent` must be called with the new session as soon as it exists.
    fn start_session(&self, args: JsonMap<String, Json>, parent: &str, on_agent: &(dyn Fn(&AgentRef) + Sync)) -> Result<(), String> {
        Err("Switchboard's tool server is not running".to_string())
    }
    /// Go `h.Dispatcher.ShowWidget(args)`.
    fn show_widget(&self, args: JsonMap<String, Json>) -> Result<(), String> {
        Err("widgets are not available".to_string())
    }
    /// Go `h.Dispatcher.askUser(ctx, tool, summary, args)`: blocks until the user answers.
    fn ask_user(&self, tool: &str, summary: &str, args: JsonMap<String, Json>) -> Result<bool, String> {
        Err("there is nobody to ask".to_string())
    }
}
