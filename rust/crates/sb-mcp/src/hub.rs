//! Hub-wired MCP server: implements `sb_core::traits::McpServer`,
//! `Handler<Arc<Agent>>`, `start_mcp`, launch argv helpers, and every
//! dispatcher and session tool from `mcp.go`.

use crate::args::{dispatcher_tail, missing_args, session_tail};
use crate::browser::call_browser_tool;
use crate::defs::{
    dispatcher_tools, host_label, session_tools_for, ANNOTATE_TOOL, BROWSER_TOOL_PREFIX,
    MEMORY_TOOL, TELL_TOOL, WIDGET_TOOL,
};
use crate::dispatcher_host::dispatcher_host;
use crate::gojson;
use crate::memory::{call_memory, entry_where, operator_store, repo_key_of};
use crate::operator_tools::{apply_operator, operator_by_id, operator_call};
use crate::server::{
    new_token, text_content, write_mcp_config, CallCtx, Handler, Listener, McpServer, RemoteHosts,
    Response, ToolResult,
};
use crate::sprite::sprite_call;
use crate::tell_dispatcher::{queue_on_agent, tell_dispatcher};
use crate::text::{
    background, cloud_name, go_quote, last_reply, match_session, one_line, prompt_line,
    state_matches, turn_by_name, user_line, widget_summary, write_questions, MatchError,
};
use crate::theme::theme_call;
use crate::ui_tools::ui_call;
use chrono::{DateTime, Local};
use sb_browser::BrowserHost;
use sb_core::accounts::resolve_account;
use sb_core::agent::{new_id, provider_name, reports_to_dispatcher, turn_source, Agent, Snapshot};
use sb_core::caps::{check_policy_mode, policy_mode_pick, read_policy, session_cap, slot_why, Policy, PolicyReader};
use sb_core::effort::{check_effort, shown_effort};
use sb_core::hub::Hub;
use sb_core::operator::{agency_or_worker, agency_prompt, operator_mode};
use sb_core::place::{local_start_folder, remote_home};
use sb_core::providers::{check_bin, first_installed, provider_or_claude};
use sb_core::start_guard::{check_dispatcher_mode, within_on};
use sb_core::time::GoTime;
use sb_core::traits::HostState;
use sb_core::types::{Entry, EntryKind, Meta, Operator, Pending, PendingCleanup, State, CLOUD_HOST};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::Arc;

/// Go `browserAllowed(meta)` (browser.go).
pub fn browser_allowed(m: &Meta) -> bool {
    m.host.is_empty() && m.cloud.is_none()
}

/// Optional cross-crate callbacks installed by the `switchboard` binary (for
/// `sb-scripts`, `sb-drivers` cloud/handoff, `sb-browser`, host load/rows, etc.).
/// Every method has a working default so tests and standalone hubs work without them.
#[allow(unused_variables)]
pub trait HubHooks: Send + Sync {
    /// Go `scriptCall`: handles `get_script_api`, `list_scripts`, `save_script`, `delete_script`.
    fn script_call(&self, ctx: &CallCtx, name: &str, args: &Map<String, Value>) -> Result<String, String> {
        Err(format!("unknown tool {name}"))
    }
    /// Go `scriptStart`: runs `:start-session` script filter before `start_session`.
    fn script_start(&self, ctx: &CallCtx, args: &mut Map<String, Value>) -> Result<CallCtx, String> {
        Ok(ctx.clone())
    }
    /// Go `handOff`: mutates `args` with folder/worktree/base/prompt from `src`.
    fn handoff(&self, src: &Arc<Agent>, args: &mut Map<String, Value>) -> Result<(), String> {
        Err("handoff is not configured".into())
    }
    /// Go `startCloud`: handles `start_session` with `host: "cloud"`.
    fn start_cloud(&self, ctx: &CallCtx, args: &Map<String, Value>, op: &Operator) -> Result<String, String> {
        Err("cloud sessions are not configured".into())
    }
    /// Go `Hub.loadReportFor(host)`.
    fn load_report(&self, host: &str) -> Result<String, String> {
        let load = sb_core::ui_data::ui_load_sample(chrono::Utc::now());
        Ok(gojson::marshal_value(&sb_core::ui_data::ui_load_value(&load)))
    }
    /// Go `Hub.hostRows()`.
    fn host_rows(&self) -> Value {
        json!([{"name": host_label(""), "kind": host_label(""), "state": "connected"}])
    }
    /// Go `Hub.workSince(from, to)`.
    fn work_since(&self, from: DateTime<Local>, to: DateTime<Local>) -> String {
        format!("No recorded work between {} and {}.", from.to_rfc3339(), to.to_rfc3339())
    }
    /// Go `Agent.ShowWidget(args)`.
    fn show_widget(&self, a: &Arc<Agent>, args: &Map<String, Value>) -> Result<String, String> {
        let mut w = sb_widget::parse(&Value::Object(args.clone())).map_err(|e| e.to_string())?;
        if w.id.is_empty() {
            w.id = new_id();
        }
        let id = w.id.clone();
        let val = serde_json::to_value(&w).map_err(|e| e.to_string())?;
        let mut updated = false;
        a.event(|i| {
            if let Some(e) = i.entries.iter_mut().find(|e| {
                e.kind == EntryKind::Widget
                    && e.widget.as_ref().and_then(|v| v.get("id")).and_then(Value::as_str) == Some(id.as_str())
            }) {
                e.widget = Some(val);
                e.rev += 1;
                updated = true;
            } else {
                i.add_entry(Entry { kind: EntryKind::Widget, widget: Some(val), ..Default::default() });
            }
            true
        });
        Ok(if updated { format!("updated {id}") } else { format!("shown {id}") })
    }
    /// Go `Agent.Annotate(args)`.
    fn annotate(&self, a: &Arc<Agent>, args: &Map<String, Value>) -> Result<String, String> {
        Err("annotate is not configured".into())
    }
    /// The local browser host, keyed by `Agent::uid`.
    fn browser_host(&self) -> Option<Arc<BrowserHost<u64>>> {
        None
    }
    /// Go `checkBinOn(h, on, account, prov)`: defaults to local `check_bin`.
    fn check_bin_on(&self, hub: &Arc<Hub>, on: &str, _account: &str, prov: &str) -> Result<(), String> {
        if !on.is_empty() {
            return Ok(());
        }
        let bins: HashMap<String, String> = hub.bins.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        check_bin(&bins, prov).map_err(|e| e.to_string())
    }
    /// Go `a.SendFrom(text, from)` delivery path (runs synchronously when called from a thread).
    fn send_from(&self, hub: &Arc<Hub>, a: &Arc<Agent>, text: &str, from: &str) {
        deliver_message(hub, a, text, from);
    }
    /// Go `h.readArchived(a)` transcript replay for archived Claude sessions.
    fn read_archived(&self, _hub: &Arc<Hub>, _a: &Arc<Agent>) {}
    /// Optional remote host lookup for `sb-repo` remote worktree / git commands.
    fn host_for(&self, _on: &str) -> Option<Arc<dyn sb_hosts::Host>> {
        None
    }
    /// Go `onAgent(ctx, a)` hook (script start callback).
    fn on_agent(&self, _ctx: &CallCtx, _a: &Arc<Agent>) {}
}

/// Default [`HubHooks`] implementation.
pub struct DefaultHooks;
impl HubHooks for DefaultHooks {}

/// Hub-wired MCP tool server.
///
/// Implements [`sb_core::traits::McpServer`] so it can be installed on a `Hub`
/// via `hub.install_mcp(...)`.
pub struct HubMcp {
    pub hub: Arc<Hub>,
    pub server: Arc<McpServer<Arc<Agent>>>,
    hooks: parking_lot::RwLock<Arc<dyn HubHooks>>,
}

struct HubHandler {
    mcp: std::sync::Weak<HubMcp>,
}

impl Handler<Arc<Agent>> for HubHandler {
    fn tools_list(&self, session: Option<&Arc<Agent>>) -> Vec<Value> {
        match session {
            Some(a) => {
                let m = a.snapshot().meta;
                session_tools_for(browser_allowed(&m), !m.operator.is_empty())
            }
            None => dispatcher_tools(),
        }
    }

    fn call_tool(
        &self,
        ctx: &CallCtx,
        session: Option<&Arc<Agent>>,
        name: &str,
        args: Map<String, Value>,
    ) -> ToolResult {
        let Some(mcp) = self.mcp.upgrade() else {
            return Err("tool server closed".into());
        };
        mcp.dispatch_tool(ctx, session, name, args)
    }
}

impl sb_core::traits::McpServer for HubMcp {
    fn forget(&self, a: &Arc<Agent>) {
        self.server.forget(a);
    }

    fn token(&self, a: &Arc<Agent>) -> String {
        if Arc::ptr_eq(&self.hub.dispatcher, a) {
            return String::new();
        }
        self.server.token_of(a)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl HubMcp {
    /// Creates an in-memory `HubMcp` without opening a TCP socket (matches Go
    /// `&mcpServer{hub: h}` in tests).
    pub fn for_hub(hub: &Arc<Hub>) -> Arc<Self> {
        Self::with_base(hub, "http://127.0.0.1:0/mcp/", &new_token())
    }

    /// Creates an in-memory `HubMcp` with an explicit base URL and dispatcher token.
    pub fn with_base(hub: &Arc<Hub>, base: &str, disp: &str) -> Arc<Self> {
        let server = Arc::new(McpServer::new(base, disp));
        let mcp = Arc::new(HubMcp {
            hub: hub.clone(),
            server: server.clone(),
            hooks: parking_lot::RwLock::new(Arc::new(DefaultHooks)),
        });
        server.set_handler(Arc::new(HubHandler { mcp: Arc::downgrade(&mcp) }));
        mcp
    }

    /// Starts a live loopback HTTP MCP listener (`127.0.0.1:0`), wires it to
    /// `hub`, and installs it via `hub.install_mcp(...)` (Go `Hub.startMCP`).
    pub fn start(hub: &Arc<Hub>) -> io::Result<Arc<Self>> {
        let listener: Listener<Arc<Agent>> = Listener::start()?;
        let mcp = Arc::new(HubMcp {
            hub: hub.clone(),
            server: listener.server.clone(),
            hooks: parking_lot::RwLock::new(Arc::new(DefaultHooks)),
        });
        listener.server.set_handler(Arc::new(HubHandler { mcp: Arc::downgrade(&mcp) }));
        hub.install_mcp(mcp.clone());
        Ok(mcp)
    }

    pub fn set_hooks(&self, hooks: Arc<dyn HubHooks>) {
        *self.hooks.write() = hooks;
    }

    pub fn hooks(&self) -> Arc<dyn HubHooks> {
        self.hooks.read().clone()
    }

    pub fn set_hosts(&self, hosts: Arc<dyn RemoteHosts>) {
        self.server.set_hosts(hosts);
    }

    /// Go `Hub.mcpPort`.
    pub fn port(&self) -> u16 {
        self.server.port()
    }

    /// Go `Hub.keepToken`.
    pub fn keep_token(&self, a: &Arc<Agent>, tok: &str) {
        self.server.keep_token(a, tok);
    }

    /// Go `mcpServer.serve`.
    pub fn serve(&self, method: &str, path: &str, body: &[u8]) -> Response {
        self.server.serve(method, path, body)
    }

    /// Go `Hub.sessionMCPURL`.
    pub fn session_mcp_url(&self, a: &Arc<Agent>) -> String {
        let url = if Arc::ptr_eq(a, &self.hub.dispatcher) {
            self.server.launch_url(None)
        } else {
            self.server.launch_url(Some(a))
        };
        let on = a.snapshot().meta.host;
        if !on.is_empty() {
            return self.server.relayed(&on, &url);
        }
        url
    }

    /// Go `Hub.dispatcherMCPArgs`.
    pub fn dispatcher_mcp_args(&self) -> Vec<String> {
        let on = dispatcher_host(&self.hub);
        let mut cfg = if !on.is_empty() {
            let url = self.session_mcp_url(&self.hub.dispatcher);
            if !url.is_empty() {
                self.server.remote_config_args(&on, &url)
            } else {
                Vec::new()
            }
        } else {
            let url = self.server.launch_url(None);
            self.server.config_args(&url)
        };
        let note = self.hub.scripts().prompt_note();
        cfg.extend(dispatcher_tail(&note));
        cfg
    }

    /// Go `Hub.sessionMCPArgs`.
    pub fn session_mcp_args(&self, a: &Arc<Agent>) -> Vec<String> {
        let url = self.session_mcp_url(a);
        let args = if !url.is_empty() {
            self.session_mcp_args_for(a, &url)
        } else {
            Vec::new()
        };
        if args.is_empty() {
            let block = operator_block(&self.hub, &a.snapshot().meta, false);
            if !block.is_empty() {
                return vec!["--append-system-prompt".into(), block];
            }
        }
        args
    }

    /// Go `Hub.sessionMCPArgsFor`.
    pub fn session_mcp_args_for(&self, a: &Arc<Agent>, url: &str) -> Vec<String> {
        let meta = a.snapshot().meta;
        let mut cfg = if !meta.host.is_empty() {
            if url.is_empty() {
                return Vec::new();
            }
            let c = self.server.remote_config_args(&meta.host, url);
            if c.is_empty() {
                return Vec::new();
            }
            c
        } else {
            let c = self.server.config_args(url);
            if c.is_empty() {
                match write_mcp_config(url) {
                    Ok(p) => vec!["--mcp-config".into(), p.to_string_lossy().into_owned()],
                    Err(_) => Vec::new(),
                }
            } else {
                c
            }
        };
        let block = operator_block(&self.hub, &meta, true);
        let chrome = self.hub.settings().chrome;
        cfg.extend(session_tail(browser_allowed(&meta), chrome, !meta.operator.is_empty(), &block));
        cfg
    }

    /// Go `mcpServer.dispatch` `tools/call` body.
    pub fn dispatch_tool(
        &self,
        ctx: &CallCtx,
        session: Option<&Arc<Agent>>,
        name: &str,
        args: Map<String, Value>,
    ) -> ToolResult {
        if let Some(a) = session {
            if name.starts_with(BROWSER_TOOL_PREFIX) {
                let allowed = browser_allowed(&a.snapshot().meta);
                let host = self
                    .hooks()
                    .browser_host()
                    .unwrap_or_else(|| Arc::new(BrowserHost::new(None, Arc::new(|_: &u64| {}))));
                return call_browser_tool(&host, &a.uid, allowed, name, &args);
            }
        }
        let text = match session {
            None => {
                missing_args(&dispatcher_tools(), name, &args)?;
                self.call_ctx(ctx, name, args)?
            }
            Some(a) if name == WIDGET_TOOL => self.hooks().show_widget(a, &args)?,
            Some(a) if name == ANNOTATE_TOOL => self.hooks().annotate(a, &args)?,
            Some(a) if name == TELL_TOOL => tell_dispatcher(a, &args)?,
            Some(a) if name == MEMORY_TOOL && !a.snapshot().meta.operator.is_empty() => {
                call_memory(&self.hub, a, &args)?
            }
            Some(_) => return Err(format!("unknown tool {name}")),
        };
        Ok(vec![text_content(&text)])
    }

    /// Go `mcpServer.call(name, args)`.
    pub fn call(&self, name: &str, args: Map<String, Value>) -> Result<String, String> {
        self.call_ctx(&CallCtx::default(), name, args)
    }

    /// Go `mcpServer.find(ref)`.
    pub fn find(&self, r: &str) -> Result<Arc<Agent>, String> {
        let agents = self.hub.agents();
        match match_session(&agents, r, |a| {
            let s = a.snapshot();
            (s.meta.id, s.meta.title)
        }) {
            Ok(a) => Ok(a),
            Err(MatchError::Ambiguous(m)) => Err(m),
            Err(MatchError::NoMatch(ref_s)) => {
                let archived = self.hub.archived();
                if let Ok(x) = match_session(&archived, r, |a| {
                    let s = a.snapshot();
                    (s.meta.id, s.meta.title)
                }) {
                    return Err(format!("{} is archived; restore it with restore_session first", x.snapshot().meta.title));
                }
                Err(MatchError::NoMatch(ref_s).to_string())
            }
        }
    }

    /// Go `mcpServer.findArchived(ref)`.
    pub fn find_archived(&self, r: &str) -> Result<Arc<Agent>, String> {
        let archived = self.hub.archived();
        match match_session(&archived, r, |a| {
            let s = a.snapshot();
            (s.meta.id, s.meta.title)
        }) {
            Ok(a) => Ok(a),
            Err(MatchError::Ambiguous(m)) => Err(m),
            Err(MatchError::NoMatch(_)) => {
                let agents = self.hub.agents();
                if match_session(&agents, r, |a| {
                    let s = a.snapshot();
                    (s.meta.id, s.meta.title)
                })
                .is_ok()
                {
                    return Err(format!("{} is on the wall, not archived", go_quote(r.trim())));
                }
                Err(format!("no archived session matches {}", go_quote(r.trim())))
            }
        }
    }

    /// Go `mcpServer.findAny(ref)`.
    pub fn find_any(&self, r: &str) -> Result<Arc<Agent>, String> {
        let mut all = self.hub.agents();
        all.extend(self.hub.archived());
        match_session(&all, r, |a| {
            let s = a.snapshot();
            (s.meta.id, s.meta.title)
        })
        .map_err(|e| e.to_string())
    }

    /// Go `mcpServer.callCtx(ctx, name, args)`.
    pub fn call_ctx(&self, ctx: &CallCtx, name: &str, mut args: Map<String, Value>) -> Result<String, String> {
        let str_arg = |a: &Map<String, Value>, k: &str| {
            a.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string()
        };
        match name {
            "list_sessions" => self.tool_list_sessions(&args),
            "read_session" => self.tool_read_session(&args),
            "start_session" => self.tool_start_session(ctx, &mut args),
            "set_goal_done" => {
                let goal = str_arg(&args, "goal");
                if goal_sessions(&self.hub, &goal).is_empty() {
                    return Err(format!("no session has the goal {}", go_quote(&goal)));
                }
                let done = args.get("done").and_then(Value::as_bool).unwrap_or(true);
                let changed = set_goal_done(&self.hub, &goal, done, false);
                match (done, changed) {
                    (true, true) => Ok(format!("Marked {goal} done and stopped its sessions.")),
                    (true, false) => Ok(format!("{goal} was already done.")),
                    (false, true) => Ok(format!("Reopened {goal}.")),
                    (false, false) => Ok(format!("{goal} was already open.")),
                }
            }
            "remove_goal" => {
                let goal = str_arg(&args, "goal");
                let list = goal_sessions(&self.hub, &goal);
                if list.is_empty() {
                    return Err(format!("no session has the goal {}", go_quote(&goal)));
                }
                for a in &list {
                    if let Err(e) = reachable(&self.hub, a) {
                        return Err(format!("{goal} was not removed: {e}"));
                    }
                }
                let left = goal_leftovers(&self.hub, &goal);
                if !left.is_empty() {
                    return Err(format!(
                        "{goal} was not removed: {}; ask the user what to do with that work",
                        left.join("; ")
                    ));
                }
                let n = remove_goal(&self.hub, &goal, true, false);
                let waiting = goal_sessions(&self.hub, &goal).len();
                if waiting > 0 {
                    return Ok(format!("Removed {n} of {goal}'s sessions. {}", leave_after_reflecting(waiting)));
                }
                Ok(format!("Removed {goal} and its {n} sessions."))
            }
            "send_message" => self.tool_send_message(&args),
            "answer_question" => self.tool_answer_question(&args),
            "session_changes" => {
                let goal = str_arg(&args, "goal");
                let list = if !goal.is_empty() {
                    let gs = goal_sessions(&self.hub, &goal);
                    if gs.is_empty() {
                        return Err(format!("no session has the goal {}", go_quote(&goal)));
                    }
                    gs
                } else {
                    vec![self.find(&str_arg(&args, "session"))?]
                };
                let out: Vec<SessionWork> = list.iter().map(|a| hub_work(&self.hub, a)).collect();
                Ok(gojson::marshal(&out))
            }
            "session_summary" => {
                let a = self.find(&str_arg(&args, "session"))?;
                let w = hub_work(&self.hub, &a);
                Ok(pr_summary(&a.snapshot(), &w))
            }
            "system_load" => self.hooks().load_report(&str_arg(&args, "host")),
            "list_hosts" => Ok(gojson::marshal_value(&self.hooks().host_rows())),
            "check_for_updates" => {
                let updater = self.hub.mu.lock().updater.clone();
                let Some(u) = updater else {
                    return Err("updates are not available".into());
                };
                let cur = u.version();
                let tag = u.check_and_stage(&|_, _| {}).map_err(|e| e.to_string())?;
                let cur = cur.trim_start_matches('v');
                if tag.is_empty() {
                    return Ok(format!("Switchboard {cur} is up to date."));
                }
                let tag = tag.trim_start_matches('v');
                Ok(format!("Switchboard {cur} is running and {tag} is downloaded and ready. Switchboard was not restarted. Tell the user the update is ready and that they restart Switchboard themselves when they choose, with the rocket button next to the Switchboard title or Restart to update in the command palette."))
            }
            "interrupt_session" => {
                let a = self.find(&str_arg(&args, "session"))?;
                reachable(&self.hub, &a)?;
                interrupt_agent(&a);
                Ok("Interrupted.".into())
            }
            WIDGET_TOOL => self.hooks().show_widget(&self.hub.dispatcher, &args),
            "get_theme" | "save_theme" | "export_theme" | "import_theme" => {
                theme_call(&self.hub, name, &args)
            }
            "get_sprite" | "save_sprite" | "delete_sprite" | "export_sprite" | "import_sprite" => {
                sprite_call(&self.hub, name, &args)
            }
            "get_ui" | "save_ui" | "use_ui" | "delete_ui" => ui_call(&self.hub, name, &args),
            "get_script_api" | "list_scripts" | "save_script" | "delete_script" => {
                self.hooks().script_call(ctx, name, &args)
            }
            "list_operators" | "create_operator" | "update_operator" => {
                operator_call(&self.hub, ctx, name, &args)
            }
            "report_problem" => {
                let said = str_arg(&args, "what_happened");
                let opened = std::sync::atomic::AtomicBool::new(false);
                self.hub.each(|v| {
                    if v.open_report(&said) {
                        opened.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                });
                if !opened.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err("no Switchboard window is open".into());
                }
                Ok("The Report a problem window is open in Switchboard with the description filled in. Tell the user to check what it includes and press Open on GitHub to file the issue with their GitHub account.".into())
            }
            "work_since" => {
                let since = str_arg(&args, "since");
                let until = str_arg(&args, "until");
                let (from, to) =
                    sb_repo::work_since::work_window(&since, &until, Local::now()).map_err(|e| e.to_string())?;
                Ok(self.hooks().work_since(from, to))
            }
            "rename_session" => {
                let a = self.find(&str_arg(&args, "session"))?;
                let title = str_arg(&args, "title");
                if title.is_empty() {
                    return Err("a title is required: a few words naming the task".into());
                }
                rename_session(&self.hub, &a, &title);
                Ok(format!("Renamed {} to {title}.", a.snapshot().meta.id))
            }
            "stop_session" => {
                let a = self.find(&str_arg(&args, "session"))?;
                if Arc::ptr_eq(&a, &self.hub.dispatcher) {
                    return Err("the dispatcher cannot be stopped".into());
                }
                reachable(&self.hub, &a)?;
                let was = is_reflecting(&a);
                stop_agent(&a);
                if !was && is_reflecting(&a) {
                    return Ok("Reflecting: it writes what it learned to memory, then ends by itself within 2 minutes.".into());
                }
                Ok("Ended.".into())
            }
            "archive_session" => {
                let a = self.find(&str_arg(&args, "session"))?;
                if Arc::ptr_eq(&a, &self.hub.dispatcher) {
                    return Err("the dispatcher cannot be archived".into());
                }
                reachable(&self.hub, &a)?;
                let s = a.snapshot();
                if s.state != State::Ended && !is_reflecting(&a) {
                    return Err(format!(
                        "{} is {}; stop it first, only an Ended session can be archived",
                        s.meta.title, s.state
                    ));
                }
                archive_session(&self.hub, &a);
                if is_reflecting(&a) {
                    return Ok("Archiving it once its reflection ends.".into());
                }
                Ok("Archived.".into())
            }
            "restore_session" => {
                let a = self.find_archived(&str_arg(&args, "session"))?;
                if !restore_session(&self.hub, &a) {
                    return Err(format!("{} is no longer archived", a.snapshot().meta.title));
                }
                Ok("Restored to the wall as Ended. A message resumes it.".into())
            }
            "remove_session" => {
                let a = self.find_any(&str_arg(&args, "session"))?;
                if Arc::ptr_eq(&a, &self.hub.dispatcher) {
                    return Err("the dispatcher cannot be removed".into());
                }
                reachable(&self.hub, &a)?;
                let s = a.snapshot();
                let reflecting = is_reflecting(&a);
                if s.state != State::Ended && !reflecting {
                    return Err(format!(
                        "{} is {}; stop it first, only an Ended session can be removed",
                        s.meta.title, s.state
                    ));
                }
                if !s.meta.worktree.is_empty() && worktree_heir(&self.hub, &a, &s.meta).is_none() {
                    let wt = meta_worktree(&s.meta);
                    let direct = sb_repo::Direct::default();
                    let top = direct.worktree_top(&wt);
                    match direct.leftovers(&wt) {
                        Err(e) => {
                            return Err(format!(
                                "could not check {}'s worktree at {}, so it was not removed: {e}",
                                s.meta.title,
                                short_path_on(&s.meta.host, &top)
                            ));
                        }
                        Ok(left) if !left.is_empty() => {
                            return Err(format!(
                                "{}'s worktree at {} on branch {} has {left}, so it was not removed; ask the user what to do with that work",
                                s.meta.title,
                                short_path_on(&s.meta.host, &top),
                                s.meta.work_branch
                            ));
                        }
                        Ok(_) => {}
                    }
                }
                remove_session(&self.hub, &a, !s.meta.worktree.is_empty());
                if is_reflecting(&a) {
                    return Ok("Removing it once its reflection ends.".into());
                }
                Ok("Removed.".into())
            }
            _ => Err(format!("unknown tool {name}")),
        }
    }

    fn tool_list_sessions(&self, args: &Map<String, Value>) -> Result<String, String> {
        let str_arg = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
        let include_done = args.get("include_done").and_then(Value::as_bool).unwrap_or(false);
        let include_archived = args.get("include_archived").and_then(Value::as_bool).unwrap_or(false);
        let goal = str_arg("goal");
        let state = str_arg("state");
        let folder = str_arg("folder");
        let mut on_host = str_arg("host");
        if on_host == host_label("") {
            on_host.clear();
        }
        let host_given = args.contains_key("host");
        let mut folders: HashMap<String, String> = HashMap::new();
        let mut folder_on = |on: &str| -> String {
            if let Some(f) = folders.get(on) {
                return f.clone();
            }
            let f = remote_home(&self.hub, on, &folder);
            folders.insert(on.to_string(), f.clone());
            f
        };

        let set = self.hub.settings();
        let mut all = self.hub.agents();
        let archived = self.hub.archived();
        let archived_count = archived.len();
        if include_archived {
            all.extend(archived);
        }

        let mut out: Vec<Value> = Vec::new();
        let mut hidden = 0usize;
        let hosts_hub = self.hub.hosts();
        let now = sb_core::time::clock::now();

        for a in &all {
            let s = a.snapshot();
            if host_given && s.meta.host != on_host {
                continue;
            }
            if !goal.is_empty() && s.meta.goal != goal {
                continue;
            }
            if !state.is_empty() && !state_matches(&s.state.to_string(), &state) {
                continue;
            }
            if !folder.is_empty() {
                let f = folder_on(&s.meta.host);
                if !within_on(&s.meta.host, &f, &s.meta.cwd) && !within_on(&s.meta.host, &f, &s.meta.repo) {
                    continue;
                }
            }
            let done = goal_done(&self.hub, &s.meta.goal);
            if done && !include_done {
                hidden += 1;
                continue;
            }
            let mut row = Map::new();
            let put_str = |row: &mut Map<String, Value>, k: &str, v: String| {
                if !v.is_empty() {
                    row.insert(k.to_string(), Value::String(v));
                }
            };
            put_str(&mut row, "id", s.meta.id.clone());
            put_str(&mut row, "title", s.meta.title.clone());
            put_str(&mut row, "agent", provider_or_claude(&s.meta.provider).to_string());
            put_str(&mut row, "goal", s.meta.goal.clone());
            put_str(&mut row, "folder", s.meta.cwd.clone());
            put_str(&mut row, "branch", s.branch.clone());
            put_str(&mut row, "state", s.state.to_string());
            put_str(&mut row, "activity", s.activity.clone());
            put_str(&mut row, "permission_mode", s.meta.mode.clone());
            put_str(&mut row, "last_reply", one_line(&last_reply(&s.entries)));
            put_str(&mut row, "from", s.meta.turn_by.clone());
            put_str(&mut row, "host", s.meta.host.clone());
            put_str(&mut row, "account", s.meta.account.clone());
            if let Some(o) = operator_by_id(&set, &s.meta.operator) {
                put_str(&mut row, "operator", o.name.clone());
            }
            if !s.meta.host.is_empty() {
                put_str(&mut row, "host_state", hosts_hub.host_state(&s.meta.host).to_string());
            }
            if done {
                row.insert("goal_done".into(), Value::Bool(true));
            }
            if !s.meta.archived.is_zero() {
                put_str(&mut row, "archived", s.meta.archived.0.to_rfc3339());
            }
            if !s.cost_unknown {
                row.insert("cost_usd".into(), Value::String(format!("{:.2}", s.cost)));
            }
            let eff = shown_effort(&s.reported_effort, &s.meta.effort);
            if !eff.is_empty() {
                row.insert("effort".into(), Value::String(eff.to_string()));
            }
            if let Some(p) = s.pending.first() {
                let w = format!("{} {}", p.tool, p.summary).trim().to_string();
                if !w.is_empty() {
                    row.insert("waiting_on_user".into(), Value::String(w));
                }
            }
            if !s.queued.is_empty() {
                row.insert("pending_messages".into(), json!(s.queued.len()));
            }
            let bg = background(&s.subs);
            if !bg.is_empty() {
                let list: Vec<Value> = bg
                    .iter()
                    .map(|b| {
                        let secs = (now.0 - b.start.0).num_seconds();
                        json!({"kind": b.kind, "description": b.desc, "running_seconds": secs})
                    })
                    .collect();
                row.insert("background".into(), Value::Array(list));
            }
            if s.state == State::Waiting {
                row.insert("resumes_at".into(), Value::String(s.meta.resume_at.0.to_rfc3339()));
            }
            out.push(Value::Object(row));
        }

        let mut note = match hidden {
            0 => String::new(),
            1 => "1 session in done goals is not shown; pass include_done to list it.".into(),
            n => format!("{n} sessions in done goals are not shown; pass include_done to list them."),
        };
        if archived_count > 0 && !include_archived {
            if archived_count == 1 {
                note.push_str(" 1 session is archived; pass include_archived to list it.");
            } else {
                note.push_str(&format!(" {archived_count} sessions are archived; pass include_archived to list them."));
            }
        }
        let clean = if set.clean_archives() { "archive" } else { "remove" };
        let note = format!("{note} Clean up setting: {clean}. {}", worktree_note(&self.hub)).trim().to_string();
        if all.is_empty() {
            return Ok(format!("The wall is empty. {note}"));
        }
        if out.is_empty() {
            return Ok(format!("No sessions match. {note}").trim().to_string());
        }
        let body = gojson::marshal_value(&Value::Array(out));
        Ok(format!("{body}\n{note}").trim().to_string())
    }

    fn tool_read_session(&self, args: &Map<String, Value>) -> Result<String, String> {
        let session = args.get("session").and_then(Value::as_str).unwrap_or("").trim();
        let a = self.find_any(session)?;
        self.hooks().read_archived(&self.hub, &a);
        let limit = args
            .get("limit")
            .and_then(Value::as_f64)
            .filter(|&f| f > 0.0)
            .map(|f| f as usize)
            .unwrap_or(20);
        let s = a.snapshot();
        let es = if s.entries.len() > limit {
            &s.entries[s.entries.len() - limit..]
        } else {
            &s.entries[..]
        };
        let mut b = format!("{} ({}), {}", s.meta.title, s.meta.id, s.state);
        if !s.meta.archived.is_zero() {
            let local = s.meta.archived.0.with_timezone(&Local);
            b.push_str(&format!(", archived {}", local.format("%a %-d %b %H:%M")));
        }
        if let Some(o) = operator_by_id(&self.hub.settings(), &s.meta.operator) {
            b.push_str(&format!(", running as {}", o.name));
        }
        let by = turn_by_name(&s.meta.turn_by);
        if !by.is_empty() {
            b.push_str(&format!(", last turn from {by}"));
        }
        b.push('\n');
        let mut asked = false;
        for e in es {
            match e.kind {
                EntryKind::User => b.push_str(&format!("\nUser: {}\n", user_line(e))),
                EntryKind::Assistant => b.push_str(&format!("\nClaude: {}\n", e.text)),
                EntryKind::Tool => {
                    let head = format!("{} {}", e.tool, e.text).trim().to_string();
                    b.push_str(&format!("  [{head}]\n"));
                    write_questions(&mut b, &e.questions);
                    if !e.questions.is_empty() && !e.detail.is_empty() {
                        b.push_str(&format!("    Answer: {}\n", e.detail));
                    }
                    if !e.questions.is_empty() {
                        asked = e.detail.is_empty();
                    }
                }
                EntryKind::Error => b.push_str(&format!("\nError: {}\n", e.text)),
                EntryKind::Widget => b.push_str(&format!("  [widget {}]\n", widget_summary(e))),
                EntryKind::Note => {}
            }
        }
        for p in &s.pending {
            if p.questions.is_empty() {
                b.push_str(&format!("\nNow waiting on the user to allow {}\n", prompt_line(&p.tool, &p.summary)));
                continue;
            }
            b.push_str("\nNow waiting on the user to answer");
            if asked {
                b.push_str(" the question above\n");
                continue;
            }
            b.push_str(":\n");
            write_questions(&mut b, &p.questions);
        }
        if let Some(c) = &s.meta.cloud {
            if !s.pending.is_empty() {
                b.push_str(&format!("Only the user can settle it, in {} at {}\n", cloud_name(&c.kind), c.url));
            }
        }
        for q in &s.queued {
            b.push_str(&format!("\nPending, not yet delivered: {}\n", q.text));
        }
        Ok(b)
    }

    fn tool_start_session(&self, ctx: &CallCtx, args: &mut Map<String, Value>) -> Result<String, String> {
        let str_arg = |a: &Map<String, Value>, k: &str| {
            a.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string()
        };
        let hooks = self.hooks();
        let ctx = hooks.script_start(ctx, args)?;
        let handoff = str_arg(args, "handoff_from");
        if !handoff.is_empty() {
            let src = self.find(&handoff)?;
            hooks.handoff(&src, args)?;
        }
        let op = apply_operator(&self.hub, args)?;
        let title = str_arg(args, "title");
        if title.is_empty() {
            return Err("a title is required: a few words naming the task".into());
        }
        let mut on = str_arg(args, "host");
        if on == host_label("") {
            on.clear();
        }
        if on == CLOUD_HOST {
            return hooks.start_cloud(&ctx, args, &op);
        }
        let dir = if on.is_empty() {
            local_start_folder(&str_arg(args, "folder"))?
        } else {
            let raw = str_arg(args, "folder");
            if raw.is_empty() {
                return Err("a folder is required".into());
            }
            remote_home(&self.hub, &on, &raw)
        };
        let set = self.hub.settings();
        let (account, ok) = resolve_account(set.accounts_on(&on), &str_arg(args, "account"));
        if !ok {
            return Err(format!("{} has no account named {}; list_hosts shows the accounts", host_label(&on), go_quote(&account)));
        }
        let prompt = str_arg(args, "prompt");
        if prompt.is_empty() {
            return Err("a prompt is required".into());
        }
        let mut mode = str_arg(args, "permission_mode");
        check_dispatcher_mode(&mode)?;
        let root = if on.is_empty() { sb_repo::Direct::default().root(&dir) } else { String::new() };
        let pol = if !root.is_empty() {
            read_policy(&on, &root, &NoRemotePolicy).unwrap_or_default()
        } else {
            Policy::default()
        };
        let op_mode = operator_mode(&op.id, &op.agency);
        if mode.is_empty() {
            let base_mode = if !op_mode.is_empty() { op_mode } else { &set.mode };
            mode = policy_mode_pick(&pol.allowed_modes, base_mode);
        }
        check_policy_mode(&pol, &root, &mode).map_err(|e| e.to_string())?;

        let goal = str_arg(args, "goal");
        let mut prov = str_arg(args, "agent").to_lowercase();
        if !prov.is_empty() && prov != "claude" && prov != "codex" && prov != "gemini" {
            return Err(format!("unknown agent {}; use claude, codex or gemini", go_quote(&prov)));
        }
        if prov.is_empty() && hooks.check_bin_on(&self.hub, &on, &account, "claude").is_err() {
            prov = first_installed(|p| p != "claude" && hooks.check_bin_on(&self.hub, &on, &account, p).is_ok()).to_string();
        }
        let model = str_arg(args, "model");
        let effort = str_arg(args, "effort").to_lowercase();
        check_effort(&prov, &model, &effort).map_err(|e| e.to_string())?;
        hooks.check_bin_on(&self.hub, &on, &account, &prov)?;

        let sctx = ctx.to_start_ctx();
        self.hub.approve_start(&sctx, &prov, &on, &dir, &mode, &op, op_mode)?;

        let wt = match args.get("worktree").and_then(Value::as_bool) {
            Some(b) => b,
            None => {
                let busy = !root.is_empty()
                    && self.hub.agents().iter().any(|a| {
                        let m = a.snapshot().meta;
                        m.host == on && m.repo == root
                    });
                sb_repo::policy::wants_worktree(&root, &pol.worktree.r#use, &set.worktrees, busy)
                    .map_err(|e| e.to_string())?
            }
        };

        let parent = sctx.start_parent().to_string();
        let (a, full) = {
            let _g = self.hub.slot_mu.lock();
            let all_active = self.hub.agents().iter().filter(|x| x.snapshot().state.busy()).count() as i64;
            let here_active = self.hub.agents().iter().filter(|x| {
                let s = x.snapshot();
                s.state.busy() && s.meta.host == on && !root.is_empty() && s.meta.repo == root
            }).count() as i64;
            let cap = if on.is_empty() {
                session_cap(set.no_session_cap, set.session_cap)
            } else {
                set.host(&on).map(|c| c.cap).unwrap_or(0)
            };
            let full = slot_why(&on, &root, all_active, here_active, cap, Ok(pol.max_sessions));
            let meta = Meta {
                id: new_id(),
                provider: if prov == "claude" { String::new() } else { prov },
                title,
                cwd: dir.clone(),
                host: on.clone(),
                account,
                model,
                effort,
                mode,
                parent: parent.clone(),
                goal: goal.clone(),
                repo: root.clone(),
                brief: prompt.clone(),
                base: str_arg(args, "base"),
                operator: op.id.clone(),
                created: GoTime::now(),
                ..Default::default()
            };
            let a = create_session(&self.hub, meta, wt)?;
            if full.is_empty() {
                a.mu.lock().claimed = true;
            }
            (a, full)
        };
        hooks.on_agent(&ctx, &a);
        let s = a.snapshot();
        let mut where_s = s.meta.cwd.clone();
        if !on.is_empty() {
            where_s.push_str(&format!(" on {on}"));
        }
        if !s.meta.work_branch.is_empty() {
            where_s.push_str(&format!(" on its own branch {}", s.meta.work_branch));
        }
        let start_note = a.mu.lock().start_note.clone();
        if !start_note.is_empty() {
            where_s.push_str(&format!(". {}", start_note.trim_end_matches('.')));
        }
        if !full.is_empty() {
            {
                let mut i = a.mu.lock();
                i.meta.held = true;
                i.enqueue(&prompt, &parent);
            }
            self.hub.holding.store(true, std::sync::atomic::Ordering::SeqCst);
            self.hub.save();
            return Ok(format!(
                "Queued {} ({}) in {where_s}: {full}. Its first prompt is held and it starts by itself when a session finishes its turn.",
                s.meta.title, s.meta.id
            ));
        }
        let hub = self.hub.clone();
        let a2 = a.clone();
        let h2 = hooks.clone();
        std::thread::spawn(move || h2.send_from(&hub, &a2, &prompt, &parent));
        Ok(format!("Started {} ({}) in {where_s}.", s.meta.title, s.meta.id))
    }

    fn tool_send_message(&self, args: &Map<String, Value>) -> Result<String, String> {
        let session = args.get("session").and_then(Value::as_str).unwrap_or("").trim();
        let text = args.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let a = self.find(session)?;
        let deny = args.get("deny_pending").and_then(Value::as_bool).unwrap_or(false);
        let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
        let (held, p) = queue_on_agent(&a, &text, "dispatcher", deny);
        let s = a.snapshot();
        let title = s.meta.title.clone();
        if let Some(p) = p {
            if !p.questions.is_empty() && force {
                return Ok(format!("Queued: {title} is waiting on the user's answer to a question, which force does not interrupt. Your message reaches it after the user answers."));
            }
            if !p.questions.is_empty() {
                return Ok(format!("Queued: {title} is waiting on the user's answer to a question. Your message reaches it after the user answers."));
            }
            return Ok(format!(
                "Queued: {title} is waiting on the user to allow {}. Your message reaches it after the user decides. To deny the prompt instead, send another message with deny_pending: true; both messages go together.",
                prompt_line(&p.tool, &p.summary)
            ));
        }
        if held && !s.meta.host.is_empty() && self.hub.hosts().host_state(&s.meta.host) != HostState::Connected {
            return Ok(format!(
                "Queued: {title} runs on {}, which is unreachable right now. The message is delivered when the host is back.",
                s.meta.host
            ));
        }
        if held && force && (s.state == State::Working || s.state == State::Starting) {
            if s.queued.iter().any(|q| q.editing) {
                return Ok(format!("Queued: the user is editing a pending message for {title}, so its turn was not interrupted. Your message reaches it when the user finishes and the turn ends."));
            }
            if send_now(&self.hub, &a, "") {
                return Ok(format!("Sent: interrupted {title}'s turn. Your message, with any other pending messages, reaches it now."));
            }
            if is_reflecting(&a) {
                return Ok(format!("Queued: {title} is writing what it learned to memory before it ends, which is not interrupted. Your message resumes it after that."));
            }
            return Ok(format!("Queued: {title}'s turn cannot be interrupted right now, for example while it compacts its context. Your message reaches it when the turn ends."));
        }
        if held {
            return Ok("Queued.".into());
        }
        let hub = self.hub.clone();
        let hooks = self.hooks();
        std::thread::spawn(move || hooks.send_from(&hub, &a, &text, "dispatcher"));
        Ok("Sent.".into())
    }

    fn tool_answer_question(&self, args: &Map<String, Value>) -> Result<String, String> {
        let session = args.get("session").and_then(Value::as_str).unwrap_or("").trim();
        let a = self.find(session)?;
        reachable(&self.hub, &a)?;
        let s = a.snapshot();
        if let Some(c) = &s.meta.cloud {
            return Err(format!(
                "{} runs in {}, where Switchboard cannot answer for the user; tell the user to answer it at {}",
                s.meta.title,
                cloud_name(&c.kind),
                c.url
            ));
        }
        let Some(p) = s.pending.iter().find(|q| !q.questions.is_empty()) else {
            if let Some(first) = s.pending.first() {
                return Err(format!(
                    "{} is not waiting on a question; it is waiting on the user to allow {}, which only the user can decide",
                    s.meta.title,
                    prompt_line(&first.tool, &first.summary)
                ));
            }
            return Err(format!("{} is not waiting on a question", s.meta.title));
        };
        let picks = crate::text::question_answers(&p.questions, args.get("answers"))?;
        if !answer_agent(&self.hub, &a, &p.req_id, true, false, &picks, "") {
            return Err(format!("{}'s question was answered or withdrawn before this answer reached it", s.meta.title));
        }
        Ok(format!("Answered. {} continues.", s.meta.title))
    }
}

struct NoRemotePolicy;
impl PolicyReader for NoRemotePolicy {
    fn read_policy(&self, _on: &str, _root: &str) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

// ---------------------------------------------------------------- Hub/Agent operations

/// Go `sessionWork` (work.go).
#[derive(Clone, Debug, Default, Serialize)]
pub struct SessionWork {
    pub session: String,
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub branch: String,
    pub files: Vec<FileWorkRow>,
    pub merged: bool,
    #[serde(rename = "worktree_left", skip_serializing_if = "String::is_empty")]
    pub left: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(rename = "error", skip_serializing_if = "String::is_empty")]
    pub err: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct FileWorkRow {
    pub path: String,
    pub status: String,
}

/// Go `Hub.work(a)`.
pub fn hub_work(hub: &Arc<Hub>, a: &Arc<Agent>) -> SessionWork {
    let s = a.snapshot();
    let mut others = Vec::new();
    for b in hub.agents() {
        let m = b.snapshot().meta;
        if !Arc::ptr_eq(&b, a) && !m.repo.is_empty() && m.host == s.meta.host && m.repo == s.meta.repo {
            others.push(m.touched);
        }
    }
    let mut edited = Vec::new();
    for e in &s.entries {
        for f in &e.diff {
            edited.push(f.path.clone());
        }
    }
    let input = sb_repo::WorkIn {
        cwd: s.meta.cwd.clone(),
        repo: s.meta.repo.clone(),
        worktree: s.meta.worktree.clone(),
        work_branch: s.meta.work_branch.clone(),
        ignored: s.meta.setup_ignored.clone(),
        checkpoints: s.meta.checkpoints.clone(),
        touched: s.meta.touched.clone(),
        edited,
        others,
    };
    let out = sb_repo::Direct::default().work(&input);
    SessionWork {
        session: s.meta.title,
        id: s.meta.id,
        folder: out.folder,
        branch: s.branch,
        files: out.files.into_iter().map(|f| FileWorkRow { path: f.path, status: f.status }).collect(),
        merged: out.merged,
        left: out.left,
        conflicts: out.conflicts,
        err: out.err,
    }
}

/// Go `prSummary` (summary.go).
pub fn pr_summary(s: &Snapshot, w: &SessionWork) -> String {
    let mut b = format!("## {}\n\n", s.meta.title);
    if !s.meta.goal.is_empty() {
        b.push_str(&format!("Goal: {}\n", s.meta.goal));
    }
    let mut agent = provider_name(&s.meta.provider).to_string();
    if !s.branch.is_empty() {
        agent.push_str(&format!(", branch `{}`", s.branch));
    }
    b.push_str(&format!("Agent: {agent}\n"));
    if !s.cost_unknown {
        b.push_str(&format!("Cost: ${:.2}\n", s.cost));
    } else if s.meta.provider == "codex" || s.meta.provider == "gemini" {
        b.push_str(&format!("Cost: unknown, {} does not report cost\n", provider_name(&s.meta.provider)));
    } else {
        b.push_str("Cost: unknown\n");
    }

    let mut prompts: Vec<String> = s
        .entries
        .iter()
        .filter(|e| e.kind == EntryKind::User && !e.text.trim().is_empty())
        .map(|e| e.text.clone())
        .collect();
    if prompts.is_empty() && !s.meta.brief.is_empty() {
        prompts.push(s.meta.brief.clone());
    }
    b.push_str("\n### Prompts\n\n");
    if prompts.is_empty() {
        b.push_str("None.\n");
    }
    for (i, p) in prompts.iter().enumerate() {
        b.push_str(&format!("{}. {}\n", i + 1, p.trim().replace('\n', "\n   ")));
    }

    b.push_str("\n### Files\n\n");
    if w.files.is_empty() {
        b.push_str("None recorded.\n");
    }
    for f in &w.files {
        b.push_str(&format!("- `{}` ({})\n", f.path, f.status.replace('_', " ")));
    }
    if !w.conflicts.is_empty() {
        b.push_str(&format!("\nConflicts with the base branch in: {}\n", w.conflicts.join(", ")));
    }

    if !s.meta.notes.is_empty() {
        b.push_str("\n### Notes\n\n");
        for n in &s.meta.notes {
            let text: Vec<&str> = n.text.split_whitespace().collect();
            b.push_str(&format!("- `{}:{}`: {}\n", n.path, n.start, text.join(" ")));
        }
    }
    b
}

/// Go `Hub.operatorBlock` (operator.go).
pub fn operator_block(hub: &Arc<Hub>, m: &Meta, tools: bool) -> String {
    if m.operator.is_empty() {
        return String::new();
    }
    let set = hub.settings();
    let Some(o) = operator_by_id(&set, &m.operator) else {
        return String::new();
    };
    let tools = tools && m.cloud.is_none();
    let store = operator_store(&o.id);
    let repo = repo_key_of(m);
    let mut b = format!(
        "You are working as {}, an operator the user set up in Switchboard: a standing identity with its own memory across sessions. Other sessions may run as {} at the same time and share that memory.",
        o.name, o.name
    );
    for (label, v) in [("Specialty", &o.specialty), ("Personality", &o.personality), ("Biases", &o.biases)] {
        if !v.trim().is_empty() {
            b.push_str(&format!("\n{label}: {}", v.trim()));
        }
    }
    b.push('\n');
    b.push_str(agency_prompt(agency_or_worker(&o.agency)));
    let all = store.entries().unwrap_or_default();
    let chosen = sb_opmem::for_prompt(&all, &repo, sb_opmem::PROMPT_BUDGET);
    if !chosen.is_empty() {
        b.push_str("\n\nYour memory for this run, by entry id:");
        let mut ids = Vec::with_capacity(chosen.len());
        for e in &chosen {
            b.push_str(&format!("\n- [{}, {}] {}", e.id, entry_where(e), e.body.replace('\n', "\n  ")));
            ids.push(e.id.clone());
        }
        let _ = store.recalled(&ids);
    }
    let left = all.len().saturating_sub(chosen.len());
    if left > 0 && tools {
        b.push_str(&format!("\n{left} more entries are not shown; search them with the {MEMORY_TOOL} tool."));
    }
    let mut runs: Vec<_> = store.runs().unwrap_or_default().into_iter().filter(|r| r.session != m.id).collect();
    if runs.len() > 5 {
        runs = runs[runs.len() - 5..].to_vec();
    }
    if !runs.is_empty() {
        b.push_str("\n\nYour last runs:");
        for run in &runs {
            b.push_str(&format!("\n- {}", run.line()));
        }
    }
    if !tools {
        b.push_str("\n\nThis run cannot write to your memory.");
        return b;
    }
    b.push_str(&format!("\n\nUse the {MEMORY_TOOL} tool to keep what will help your later runs. Write a short entry when you learn something lasting about the user, a repo or your specialty, and tag it with the repo when it only applies there. Replace an entry that is out of date and delete one that is wrong. Search memory before guessing at something you may have learned before. Do not store what the repo or this conversation already records."));
    b
}

/// Go `Hub.worktreeNote` (worktree_rule.go).
pub fn worktree_note(hub: &Arc<Hub>) -> String {
    let set = hub.settings();
    let mut note = format!(
        "New sessions use a worktree: {}",
        sb_repo::policy::worktree_rule_label(sb_repo::policy::worktree_rule(&set.worktrees))
    );
    let mut repos: Vec<(String, String)> = Vec::new();
    let hosts_hub = hub.hosts();
    for a in hub.agents().into_iter().chain(hub.archived()) {
        let m = a.snapshot().meta;
        let key = (m.host.clone(), m.repo.clone());
        if m.repo.is_empty() || repos.contains(&key) || (!m.host.is_empty() && hosts_hub.host_state(&m.host) != HostState::Connected) {
            continue;
        }
        repos.push(key);
        let pol = read_policy(&m.host, &m.repo, &NoRemotePolicy).unwrap_or_default();
        if pol.worktree.r#use.is_empty() {
            continue;
        }
        let mut where_s = m.repo.clone();
        if !m.host.is_empty() {
            where_s.push_str(&format!(" on {}", m.host));
        }
        note.push_str(&format!(
            "; {} in {where_s}",
            sb_repo::policy::worktree_rule_label(&pol.worktree.r#use)
        ));
    }
    note.push('.');
    note
}

/// Go `reachable(a)` (place.go).
pub fn reachable(hub: &Arc<Hub>, a: &Arc<Agent>) -> Result<(), String> {
    let m = a.snapshot().meta;
    if m.host.is_empty() || hub.hosts().host_state(&m.host) == HostState::Connected {
        return Ok(());
    }
    Err(format!(
        "{} runs on {}, which is unreachable right now; try again when it is back, or send a message, which waits until then",
        m.title, m.host
    ))
}

/// Go `shortPath` / `shortPathOn`.
pub fn short_path_on(on: &str, p: &str) -> String {
    let mut p = p.to_string();
    if on.is_empty() {
        let home = sb_core::place::home_dir();
        if !home.is_empty() && p.starts_with(&home) {
            p = format!("~{}", &p[home.len()..]);
        }
    }
    let sep = if on.is_empty() { std::path::MAIN_SEPARATOR } else { '/' };
    let parts: Vec<&str> = p.split(sep).collect();
    if parts.len() > 4 {
        format!("…{sep}{}", parts[parts.len() - 3..].join(&sep.to_string()))
    } else {
        p
    }
}

fn meta_worktree(m: &Meta) -> sb_repo::Worktree {
    sb_repo::Worktree {
        cwd: m.cwd.clone(),
        repo: m.repo.clone(),
        worktree: m.worktree.clone(),
        branch: m.work_branch.clone(),
        ignored: m.setup_ignored.clone(),
    }
}

pub fn is_reflecting(a: &Arc<Agent>) -> bool {
    a.mu.lock().refl.is_some()
}

pub fn leave_after_reflecting(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => "1 operator session leaves once it reflects.".into(),
        n => format!("{n} operator sessions leave once they reflect."),
    }
}

/// Go `Hub.GoalDone`.
pub fn goal_done(hub: &Arc<Hub>, name: &str) -> bool {
    !name.is_empty() && hub.mu.lock().done_goals.contains_key(name)
}

/// Go `Hub.GoalDoneAt`.
pub fn goal_done_at(hub: &Arc<Hub>, name: &str) -> GoTime {
    hub.mu.lock().done_goals.get(name).copied().unwrap_or_default()
}

/// Go `Hub.goalSessions`.
pub fn goal_sessions(hub: &Arc<Hub>, name: &str) -> Vec<Arc<Agent>> {
    if name.is_empty() {
        return Vec::new();
    }
    hub.agents().into_iter().filter(|a| a.snapshot().meta.goal == name).collect()
}

/// Go `Hub.SetGoalDone`.
pub fn set_goal_done(hub: &Arc<Hub>, name: &str, done: bool, by_user: bool) -> bool {
    if name.is_empty() {
        return false;
    }
    let changed = {
        let mut i = hub.mu.lock();
        let was = i.done_goals.contains_key(name);
        if was == done {
            return false;
        }
        if done {
            i.done_goals.insert(name.to_string(), GoTime::now());
        } else {
            i.done_goals.remove(name);
        }
        true
    };
    let list = goal_sessions(hub, name);
    if done {
        for a in &list {
            halt_agent(hub, a);
        }
    }
    hub.save();
    hub.each(|v| v.goals_changed());
    let mut extra = Map::new();
    extra.insert("goal".into(), json!(name));
    extra.insert("by-user".into(), json!(by_user));
    hub.scripts().event(if done { "goal-done" } else { "goal-reopened" }, None, Some(extra));
    if by_user && list.iter().any(|a| reports_to_dispatcher(&a.snapshot().meta.parent)) {
        let what = if done { "marked the goal done; its sessions were stopped" } else { "reopened the goal" };
        hub.mu.lock().reports.push(format!("{name}: the user {what}."));
    }
    changed
}

/// Go `Hub.goalLeftovers`.
pub fn goal_leftovers(hub: &Arc<Hub>, name: &str) -> Vec<String> {
    let direct = sb_repo::Direct::default();
    let mut out = Vec::new();
    for a in goal_sessions(hub, name) {
        let m = a.snapshot().meta;
        if m.worktree.is_empty() {
            continue;
        }
        let wt = meta_worktree(&m);
        let left = direct.leftovers(&wt).unwrap_or_else(|_| "changes Switchboard could not check".into());
        if !left.is_empty() {
            let top = direct.worktree_top(&wt);
            out.push(format!(
                "{}'s worktree at {} on branch {} has {left}",
                m.title,
                short_path_on(&m.host, &top),
                m.work_branch
            ));
        }
    }
    out
}

/// Go `Hub.RemoveGoal`.
pub fn remove_goal(hub: &Arc<Hub>, name: &str, keep_work: bool, by_user: bool) -> usize {
    if name.is_empty() {
        return 0;
    }
    let list = goal_sessions(hub, name);
    let dispatched = list.iter().any(|a| reports_to_dispatcher(&a.snapshot().meta.parent));
    let direct = sb_repo::Direct::default();
    let mut gone = 0;
    for a in &list {
        let m = a.snapshot().meta;
        let mut drop = !m.worktree.is_empty();
        if drop && keep_work {
            let wt = meta_worktree(&m);
            drop = matches!(direct.leftovers(&wt), Ok(left) if left.is_empty());
        }
        {
            let mut i = a.mu.lock();
            if i.p.is_none() && i.refl.is_none() {
                i.meta.unreflected = false;
            }
        }
        remove_session(hub, a, drop);
        if !hub.agents().iter().any(|x| Arc::ptr_eq(x, a)) {
            gone += 1;
        }
    }
    if gone == list.len() {
        hub.mu.lock().done_goals.remove(name);
    }
    hub.save();
    hub.each(|v| v.goals_changed());
    if gone == list.len() {
        let mut extra = Map::new();
        extra.insert("goal".into(), json!(name));
        extra.insert("by-user".into(), json!(by_user));
        hub.scripts().event("goal-removed", None, Some(extra));
    }
    if by_user && dispatched {
        hub.mu.lock().reports.push(format!("{name}: the user removed the goal and its sessions."));
    }
    gone
}

/// Go `Hub.worktreeHeir`.
pub fn worktree_heir(hub: &Arc<Hub>, a: &Arc<Agent>, m: &Meta) -> Option<Arc<Agent>> {
    if m.worktree.is_empty() {
        return None;
    }
    for o in hub.agents().into_iter().chain(hub.archived()) {
        if Arc::ptr_eq(&o, a) {
            continue;
        }
        let om = o.snapshot().meta;
        if om.host == m.host && within_on(&m.host, &m.worktree, &om.cwd) {
            return Some(o);
        }
    }
    None
}

/// Go `Hub.Remove`.
pub fn remove_session(hub: &Arc<Hub>, a: &Arc<Agent>, mut drop_worktree: bool) {
    if Arc::ptr_eq(a, &hub.dispatcher) {
        return;
    }
    let proc_ref = a.snapshot().meta.host_proc;
    halt_agent(hub, a);
    let meta = a.snapshot().meta;
    if let Some(heir) = worktree_heir(hub, a, &meta) {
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
    if !meta.host.is_empty() && hub.hosts().host_state(&meta.host) != HostState::Connected {
        hub.queue_cleanup(PendingCleanup {
            meta: meta.clone(),
            proc: proc_ref,
            remove: true,
            worktree: drop_worktree,
        });
        drop_worktree = false;
    } else if !meta.repo.is_empty() && meta.host.is_empty() {
        sb_repo::Direct::default().drop_checkpoints(&meta.repo, &meta.id);
    }
    if drop_worktree && meta.host.is_empty() {
        let _ = sb_repo::Direct::default().remove_worktree(&meta_worktree(&meta));
    }
    let (was_archived, mcp, br) = {
        let mut i = hub.mu.lock();
        i.agents.retain(|x| !Arc::ptr_eq(x, a));
        let was_arch = i.archived.iter().any(|x| Arc::ptr_eq(x, a));
        i.archived.retain(|x| !Arc::ptr_eq(x, a));
        i.drafts.remove(&a.uid);
        (was_arch, i.mcp.clone(), i.browser.clone())
    };
    if let Some(m) = mcp {
        m.forget(a);
    }
    if let Some(b) = br {
        let a2 = a.clone();
        std::thread::spawn(move || b.close(&a2));
    }
    hub.save();
    hub.each(|v| {
        v.agent_removed(a);
        if was_archived {
            v.archived_changed();
        }
    });
}

/// Go `Hub.Archive`.
pub fn archive_session(hub: &Arc<Hub>, a: &Arc<Agent>) {
    if Arc::ptr_eq(a, &hub.dispatcher) {
        return;
    }
    halt_agent(hub, a);
    let (mcp, br) = {
        let mut i = hub.mu.lock();
        let Some(pos) = i.agents.iter().position(|x| Arc::ptr_eq(x, a)) else {
            return;
        };
        i.agents.remove(pos);
        i.archived.push(a.clone());
        i.drafts.remove(&a.uid);
        (i.mcp.clone(), i.browser.clone())
    };
    a.mu.lock().meta.archived = GoTime::now();
    if let Some(m) = mcp {
        m.forget(a);
    }
    if let Some(b) = br {
        let a2 = a.clone();
        std::thread::spawn(move || b.close(&a2));
    }
    hub.save();
    hub.each(|v| {
        v.agent_removed(a);
        v.archived_changed();
    });
}

/// Go `Hub.Restore`.
pub fn restore_session(hub: &Arc<Hub>, a: &Arc<Agent>) -> bool {
    {
        let mut i = hub.mu.lock();
        let Some(pos) = i.archived.iter().position(|x| Arc::ptr_eq(x, a)) else {
            return false;
        };
        i.archived.remove(pos);
        i.agents.push(a.clone());
    }
    let goal = {
        let mut i = a.mu.lock();
        i.meta.archived = GoTime::zero();
        i.state = State::Ended;
        i.activity.clear();
        i.meta.goal.clone()
    };
    if goal_done(hub, &goal) {
        set_goal_done(hub, &goal, false, false);
    }
    hub.save();
    hub.each(|v| {
        v.agent_added(a);
        v.archived_changed();
    });
    true
}

/// Go `Hub.Rename`.
pub fn rename_session(hub: &Arc<Hub>, a: &Arc<Agent>, title: &str) {
    a.mu.lock().meta.title = title.to_string();
    hub.save();
    a.changed();
}

/// Go `Agent.Interrupt`.
pub fn interrupt_agent(a: &Arc<Agent>) {
    if a.running() {
        a.drv().interrupt(a);
    }
}

/// Go `Agent.Stop`.
pub fn stop_agent(a: &Arc<Agent>) {
    if let Some(h) = a.hub() {
        halt_agent(&h, a);
    } else {
        a.mu.lock().state = State::Ended;
    }
}

/// Go `Agent.halt`.
pub fn halt_agent(hub: &Arc<Hub>, a: &Arc<Agent>) {
    let (proc, idle, away) = {
        let mut i = a.mu.lock();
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
        let mut away = PendingCleanup::default();
        if !i.meta.host_proc.is_empty() && hub.hosts().host_state(&i.meta.host) != HostState::Connected {
            away = PendingCleanup {
                meta: i.meta.clone(),
                proc: i.meta.host_proc.clone(),
                ..Default::default()
            };
            i.meta.host_proc.clear();
        }
        (p, idle, away)
    };
    let has_away = !away.proc.is_empty();
    if has_away {
        hub.queue_cleanup(away);
    }
    if let Some(p) = proc {
        p.stop();
    }
    if idle || has_away {
        a.changed();
    }
}

/// Go `Agent.Answer` / `Agent.resolve`.
pub fn answer_agent(
    hub: &Arc<Hub>,
    a: &Arc<Agent>,
    req_id: &str,
    allow: bool,
    always: bool,
    answers: &BTreeMap<String, String>,
    reason: &str,
) -> bool {
    let p: Arc<Pending> = {
        let mut i = a.mu.lock();
        if i.meta.cloud.is_some() {
            return false;
        }
        let Some(pos) = i.pending.iter().position(|q| q.req_id == req_id) else {
            return false;
        };
        let p = i.pending.remove(pos);
        if i.pending.is_empty() && i.state == State::NeedsYou {
            let between_turns = matches!(i.asked_from, State::Background | State::Done);
            if between_turns {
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
    a.changed();
    if let Some(decide) = &p.decide {
        decide(allow);
    } else {
        a.drv().answer(a, &p, allow, always, answers, reason);
    }
    // Flush queued messages if the agent is now idle/between turns.
    flush_queued(hub, a);
    true
}

/// Go `Agent.SendNow`.
pub fn send_now(hub: &Arc<Hub>, a: &Arc<Agent>, text: &str) -> bool {
    let text = text.trim();
    let live = {
        let mut i = a.mu.lock();
        if !text.is_empty() {
            i.enqueue(text, "");
        }
        i.editing = 0;
        i.busy() && i.p.is_some() && !i.compacting && i.refl.is_none()
    };
    a.changed();
    if live {
        a.drv().interrupt(a);
        return true;
    }
    deliver_message(hub, a, "", "");
    false
}

/// Go `Agent.flushQueued` using `deliver_message`.
pub fn flush_queued(hub: &Arc<Hub>, a: &Arc<Agent>) {
    let ready = {
        let i = a.mu.lock();
        (!i.busy() || i.steerable(a))
            && i.editing == 0
            && !i.queue.is_empty()
            && !i.waits_for_host(a)
            && !i.stop_asked
            && !i.setting_up
            && i.pending.is_empty()
    };
    if ready {
        deliver_message(hub, a, "", "");
    }
}

/// Delivers `text` (and any queued messages) to `a`'s driver, matching Go's
/// `Agent.deliver` semantics for permission prompt denial, queuing, turn
/// attribution (`meta.turn_by`), and `Driver::send`.
pub fn deliver_message(hub: &Arc<Hub>, a: &Arc<Agent>, text: &str, from: &str) {
    let mut text = text.trim().to_string();
    let mut from = from.to_string();
    let mut pending_to_deny: Option<Arc<Pending>> = None;
    let mut combined_from = String::new();
    {
        let mut i = a.mu.lock();
        if !i.queue.is_empty() {
            let mut msgs = std::mem::take(&mut i.queue);
            if !text.is_empty() {
                msgs.push(sb_core::types::Queued {
                    id: 0,
                    text: text.clone(),
                    from: from.clone(),
                    editing: false,
                    images: Vec::new(),
                });
            }
            let parts: Vec<String> = msgs.iter().map(|m| m.text.clone()).filter(|s| !s.is_empty()).collect();
            text = parts.join("\n\n");
            combined_from = turn_source(&msgs).to_string();
            if let Some(last) = msgs.last() {
                from = last.from.clone();
            }
        }
        if text.is_empty() {
            return;
        }
        if !i.pending.is_empty() && i.pending[0].questions.is_empty() {
            pending_to_deny = Some(i.pending.remove(0));
            if i.pending.is_empty() && i.state == State::NeedsYou {
                i.state = State::Working;
                i.activity = "Thinking".into();
            }
        } else {
            if combined_from.is_empty() {
                combined_from = if from.is_empty() { "user".into() } else { from.clone() };
            }
            i.meta.turn_by = combined_from;
            i.add_entry(Entry {
                kind: EntryKind::User,
                text: text.clone(),
                from: from.clone(),
                ..Default::default()
            });
            i.state = State::Working;
            if i.activity.is_empty() {
                i.activity = "Thinking".into();
            }
            i.turn_from = GoTime::now();
        }
    }
    a.changed();
    if let Some(p) = pending_to_deny {
        let who = if from == "dispatcher" { "the dispatcher" } else { "the user" };
        let reason = format!("Denied because {who} said:\n{text}");
        a.drv().answer(a, &p, false, false, &BTreeMap::new(), &reason);
        return;
    }
    let goal = a.snapshot().meta.goal;
    if goal_done(hub, &goal) {
        set_goal_done(hub, &goal, false, false);
    }
    let _ = a.drv().send(a, &text, &[]);
}

/// Go `Hub.New(m, worktree)` for `start_session`.
pub fn create_session(hub: &Arc<Hub>, mut m: Meta, worktree: bool) -> Result<Arc<Agent>, String> {
    if m.title.is_empty() {
        m.title = Path::new(&m.cwd)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    if m.id.is_empty() {
        m.id = new_id();
    }
    if m.host.is_empty() && m.repo.is_empty() {
        m.repo = sb_repo::Direct::default().root(&m.cwd);
    }
    if worktree && m.host.is_empty() && !m.repo.is_empty() {
        let home = sb_platform::data_dir()
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("switchboard")
            .join("worktrees");
        let added = sb_repo::Direct::default()
            .add_worktree(&m.cwd, &home.to_string_lossy(), &m.title, &m.base)
            .map_err(|e| e.to_string())?;
        m.cwd = added.path.clone();
        m.worktree = added.path;
        m.work_branch = added.branch;
    }
    let a = Agent::new(Arc::downgrade(hub), m);
    {
        let mut i = hub.mu.lock();
        i.agents.push(a.clone());
    }
    hub.save();
    hub.each(|v| v.agent_added(&a));
    Ok(a)
}
