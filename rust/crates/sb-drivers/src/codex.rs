//! Port of codex.go: the `codex app-server` JSON-RPC protocol.

use crate::session::Session;
use crate::shim::{Entry, EntryKind, Meta, Pending, QOption, Question};
use crate::util::*;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

/// codex.go codexPolicy: approval policy, thread sandbox mode and the
/// turn's sandbox policy for a permission mode.
pub fn codex_policy(mode: &str) -> (&'static str, &'static str, Value) {
    match mode {
        "plan" => ("on-request", "read-only", json!({"type": "readOnly", "networkAccess": false})),
        "bypassPermissions" => ("never", "danger-full-access", json!({"type": "dangerFullAccess"})),
        "acceptEdits" | "auto" => ("on-request", "workspace-write", codex_workspace()),
        _ => ("untrusted", "workspace-write", codex_workspace()),
    }
}

pub fn codex_workspace() -> Value {
    json!({"type": "workspaceWrite", "writableRoots": [], "networkAccess": false,
        "excludeTmpdirEnvVar": false, "excludeSlashTmp": false})
}

/// codex.go codexPolicyFor: the turn/start approval and sandbox policy.
/// `container` is isContainer(m.Host).
pub fn codex_policy_for(m: &Meta, container: bool) -> (&'static str, Value) {
    if m.about.is_some() {
        return ("never", json!({"type": "readOnly", "networkAccess": false}));
    }
    let (approval, _, mut sandbox) = codex_policy(&m.mode);
    if sandbox["type"] == "workspaceWrite" && container {
        sandbox = json!({"type": "dangerFullAccess"});
    }
    (approval, sandbox)
}

/// codex.go codexStartParams: thread/start params. `session_prompt` is
/// mcp.go sessionPrompt (sent as developer instructions with the MCP url).
pub fn codex_start_params(m: &Meta, mcp_url: &str, container: bool, session_prompt: &str) -> Map<String, Value> {
    let (mut approval, mut sandbox, _) = codex_policy(&m.mode);
    if m.about.is_some() {
        (approval, sandbox) = ("never", "read-only");
    } else if sandbox == "workspace-write" && container {
        sandbox = "danger-full-access";
    }
    let mut params = Map::new();
    params.insert("cwd".into(), json!(m.cwd));
    params.insert("approvalPolicy".into(), json!(approval));
    params.insert("sandbox".into(), json!(sandbox));
    if !m.model.is_empty() {
        params.insert("model".into(), json!(m.model));
    }
    let mut cfg = Map::new();
    if !m.effort.is_empty() {
        cfg.insert("model_reasoning_effort".into(), json!(m.effort));
    }
    if !mcp_url.is_empty() {
        cfg.insert("mcp_servers".into(), json!({"switchboard": {"url": mcp_url}}));
        cfg.insert("developer_instructions".into(), json!(session_prompt));
    }
    if !cfg.is_empty() {
        params.insert("config".into(), Value::Object(cfg));
    }
    params
}

/// codex.go (*Agent).codexParams: start params with the instructions for
/// this session. `instructions` is hub.sessionInstructions (or the
/// dispatcher prompt for the dispatcher, which only replaces an existing
/// config's instructions).
pub fn codex_params(
    m: &Meta,
    mcp_url: &str,
    container: bool,
    session_prompt: &str,
    dispatcher_prompt: Option<&str>,
    instructions: &str,
) -> Map<String, Value> {
    let mut params = codex_start_params(m, mcp_url, container, session_prompt);
    if let Some(dp) = dispatcher_prompt {
        if let Some(Value::Object(cfg)) = params.get_mut("config") {
            cfg.insert("developer_instructions".into(), json!(dp));
        }
        return params;
    }
    if !instructions.is_empty() {
        let cfg = params.entry("config").or_insert_with(|| Value::Object(Map::new()));
        cfg["developer_instructions"] = json!(instructions);
    }
    params
}

pub fn initialize_params() -> Value {
    json!({"clientInfo": {"name": "switchboard", "title": "Switchboard", "version": "0.1"}})
}

pub fn account_read_params() -> Value {
    json!({"refreshToken": false})
}

/// account/read: whether codex needs a login first.
pub fn needs_login(raw: &Value) -> bool {
    vbool(raw, "requiresOpenaiAuth") && matches!(raw.get("account"), None | Some(Value::Null))
}

/// thread/start and thread/resume results.
#[derive(Debug, Default, Deserialize)]
pub struct ThreadResult {
    #[serde(default)]
    pub thread: ThreadInfo,
    #[serde(default, rename = "reasoningEffort")]
    pub effort: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ThreadInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub turns: Option<Vec<ThreadTurn>>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ThreadTurn {
    #[serde(default)]
    pub items: Option<Vec<Value>>,
}

/// The turn/start params. `input` is from [`codex_input`].
pub fn turn_start_params(thread: &str, approval: &str, sandbox: Value, input: Vec<Value>, effort: &str) -> Value {
    let mut p = json!({"threadId": thread, "approvalPolicy": approval, "sandboxPolicy": sandbox, "input": input});
    if !effort.is_empty() {
        p["effort"] = json!(effort);
    }
    p
}

/// attach.go codexInputWith: text plus local image paths.
pub fn codex_input(text: &str, image_paths: &[String]) -> Vec<Value> {
    let mut v = Vec::new();
    if !text.is_empty() || image_paths.is_empty() {
        v.push(json!({"type": "text", "text": text, "text_elements": []}));
    }
    for p in image_paths {
        v.push(json!({"type": "localImage", "path": p}));
    }
    v
}

pub fn interrupt_params(thread: &str, turn: &str) -> Value {
    json!({"threadId": thread, "turnId": turn})
}

/// codex.go codexCommand: strips the login-shell wrapper codex reports.
pub fn codex_command(c: &str) -> String {
    for sh in ["/bin/zsh -lc ", "/bin/bash -lc ", "bash -lc ", "zsh -lc ", "sh -c "] {
        if let Some(rest) = c.strip_prefix(sh) {
            return rest.trim_matches(|ch| ch == '\'' || ch == '"').to_string();
        }
    }
    c.to_string()
}

/// Driver-private state (codexDriver): file lists of fileChange items, by item id.
#[derive(Debug, Default)]
pub struct CodexState {
    pub files: HashMap<String, String>,
}

impl CodexState {
    /// codex.go toolOf: the tool name, summary and station of an item.
    pub fn tool_of(&mut self, it: &Value) -> (String, String, &'static str) {
        let s = |k| vstr(it, k);
        match s("type") {
            "commandExecution" => {
                let cmd = codex_command(s("command"));
                let acts = varr(it, "commandActions");
                if acts.len() == 1 {
                    let act = &acts[0];
                    let path = vstr(act, "path");
                    match act.get("type").and_then(Value::as_str) {
                        Some("read") => return ("Read".into(), short_path(path), "Read"),
                        Some("search") => return ("Grep".into(), one_line(vstr(act, "query")), "Read"),
                        Some("listFiles") => return ("Glob".into(), short_path(path), "Read"),
                        _ => {}
                    }
                }
                ("Bash".into(), one_line(&cmd), command_station(&cmd))
            }
            "fileChange" => {
                let paths: Vec<String> = varr(it, "changes").iter().map(|c| short_path(vstr(c, "path"))).collect();
                let joined = paths.join(", ");
                self.files.insert(s("id").into(), joined.clone());
                ("Edit".into(), one_line(&joined), "Code")
            }
            "mcpToolCall" => (format!("{}.{}", s("server"), s("tool")), String::new(), "Run"),
            "webSearch" => ("WebSearch".into(), one_line(s("query")), "Read"),
            _ => (String::new(), String::new(), ""),
        }
    }

    /// codex.go item: an item/started or item/completed (or a replayed item).
    pub fn item<S: Session + ?Sized>(&mut self, a: &mut S, it: &Value, done: bool) -> bool {
        let typ = vstr(it, "type");
        let id = vstr(it, "id");
        match typ {
            "agentMessage" => {
                if done {
                    a.say(vstr(it, "text"));
                }
                return done;
            }
            "userMessage" => {
                if a.replaying() && done {
                    for c in varr(it, "content") {
                        let t = vstr(c, "text");
                        if !t.is_empty() {
                            a.add_entry(Entry { kind: EntryKind::User, text: t.into(), ..Default::default() });
                        }
                    }
                }
                return false;
            }
            "reasoning" => {
                if !done {
                    a.think();
                }
                return !done;
            }
            _ => {}
        }
        let (name, sum, station) = self.tool_of(it);
        if name.is_empty() {
            return false;
        }
        if !a.has_tool(id) {
            a.tool_start(id, &name, &sum, station);
        }
        if !done {
            return true;
        }
        let status = vstr(it, "status");
        let mut detail = vstr(it, "aggregatedOutput").to_string();
        if typ == "fileChange" {
            let changes = varr(it, "changes");
            if !a.set_codex_diffs(id, changes) {
                detail = changes.iter().map(|c| vstr(c, "diff")).collect();
            }
        }
        if let Some(e) = it.get("error").filter(|e| e.is_object()) {
            detail = vstr(e, "message").into();
        }
        if status == "declined" {
            detail = "Declined".into();
        }
        a.tool_end(id, &detail, status == "failed" || status == "declined");
        true
    }
}

/// What to do with a server notification, outside the agent lock.
#[derive(Debug, PartialEq)]
pub enum Note {
    /// Ignore it (another thread's, or unknown).
    Ignore,
    /// account/rateLimits/updated: codexLimits(hub, key, params).
    Limits(Value),
    /// Apply under the lock with [`apply_note`].
    Event(String, Value),
}

/// codex.go handle, the notification half: filters by thread.
pub fn classify_note(method: &str, params: Value, thread: &str) -> Note {
    let t = vstr(&params, "threadId");
    if !t.is_empty() && !thread.is_empty() && t != thread {
        return Note::Ignore;
    }
    match method {
        "account/rateLimits/updated" => Note::Limits(params),
        "thread/tokenUsage/updated" | "item/started" | "item/completed" | "turn/started" | "turn/completed" => {
            Note::Event(method.into(), params)
        }
        _ => Note::Ignore,
    }
}

/// Applies a notification under the agent lock. `set_turn` stores a.turn.
pub fn apply_note<S: Session + ?Sized>(
    st: &mut CodexState,
    a: &mut S,
    method: &str,
    params: &Value,
    set_turn: &mut dyn FnMut(&str),
) -> bool {
    match method {
        "thread/tokenUsage/updated" => a.codex_context(params),
        "item/started" | "item/completed" => st.item(a, vobj(params, "item"), method == "item/completed"),
        "turn/started" => {
            set_turn(vstr(vobj(params, "turn"), "id"));
            a.live();
            true
        }
        "turn/completed" => {
            let turn = vobj(params, "turn");
            let mut err = String::new();
            if is(turn, "status", "failed") {
                if let Some(e) = turn.get("error").filter(|e| e.is_object()) {
                    err = vstr(e, "message").into();
                }
                if err.is_empty() {
                    err = "The turn failed.".into();
                }
            }
            a.turn_end(&err);
            true
        }
        _ => false,
    }
}

/// codexAsk, kept in Pending.raw as JSON.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, Deserialize)]
pub struct CodexAsk {
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub qids: BTreeMap<String, String>,
    #[serde(default)]
    pub granted: Value,
}

/// What to do with a server request.
pub enum Request {
    Ask(Pending),
    Reply(Value),
    ReplyError(String),
}

/// codex.go request: turns a server request into a prompt for the user,
/// or an immediate answer. `files` looks up the file list of a fileChange item.
pub fn request(method: &str, id: Value, params: &Value, files: &dyn Fn(&str) -> String) -> Request {
    let s = |k| vstr(params, k);
    let mut ask = CodexAsk { id, method: method.into(), ..Default::default() };
    let mut pd = Pending::default();
    match method {
        "item/commandExecution/requestApproval" => {
            let cmd = codex_command(s("command"));
            pd.tool = "Bash".into();
            pd.summary = one_line(&cmd);
            pd.input = as_map(&json!({"command": cmd}));
            pd.can_always = true;
        }
        "item/fileChange/requestApproval" => {
            let mut f = files(s("itemId"));
            if f.is_empty() {
                f = s("grantRoot").into();
            }
            pd.tool = "Edit".into();
            pd.summary = f;
            pd.can_always = true;
        }
        "execCommandApproval" => {
            let parts: Vec<&str> = varr(params, "command").iter().map(|c| c.as_str().unwrap_or("")).collect();
            pd.tool = "Bash".into();
            pd.summary = one_line(&parts.join(" "));
            pd.can_always = true;
        }
        "applyPatchApproval" => {
            pd.tool = "Edit".into();
            pd.summary = one_line(s("reason"));
            pd.can_always = true;
        }
        "item/permissions/requestApproval" => {
            pd.tool = "Permissions".into();
            pd.summary = one_line(s("reason"));
            ask.granted = params.get("permissions").cloned().unwrap_or(Value::Null);
        }
        "item/tool/requestUserInput" => {
            for q in varr(params, "questions") {
                let text = vstr(q, "question");
                ask.qids.insert(text.into(), vstr(q, "id").into());
                let options = varr(q, "options")
                    .iter()
                    .map(|o| QOption { label: vstr(o, "label").into(), description: vstr(o, "description").into() })
                    .collect();
                pd.questions.push(Question { question: text.into(), header: vstr(q, "header").into(), options, multi_select: false });
            }
            pd.tool = "AskUserQuestion".into();
        }
        "mcpServer/elicitation/request" => {
            return Request::Reply(json!({"action": "decline", "content": null, "_meta": null}));
        }
        _ => return Request::ReplyError(format!("switchboard does not handle {method}")),
    }
    pd.req_id = match &ask.id {
        Value::String(s) => serde_json::to_string(s).unwrap_or_default(),
        v => v.to_string(),
    };
    pd.raw = Some(serde_json::to_value(&ask).unwrap_or(Value::Null));
    Request::Ask(pd)
}

/// codex.go answer: the reply result for a prompt, with the request id to
/// reply to. None when the prompt is not codex's.
pub fn answer(
    pd: &Pending,
    allow: bool,
    always: bool,
    answers: Option<&BTreeMap<String, String>>,
    reason: &str,
) -> Option<(Value, Value)> {
    let ask: CodexAsk = serde_json::from_value(pd.raw.clone()?).ok()?;
    let result = match ask.method.as_str() {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            let dec = match (allow, always) {
                (false, _) => "decline",
                (true, false) => "accept",
                (true, true) => "acceptForSession",
            };
            json!({"decision": dec})
        }
        "execCommandApproval" | "applyPatchApproval" => {
            let reason = if reason.is_empty() { "The user declined this." } else { reason };
            let dec = match (allow, always) {
                (false, _) => json!({"denied": {"rejection": reason}}),
                (true, false) => json!("approved"),
                (true, true) => json!("approved_for_session"),
            };
            json!({"decision": dec})
        }
        "item/permissions/requestApproval" => {
            let mut perms = Map::new();
            if allow {
                if let Some(g) = ask.granted.as_object() {
                    for (k, v) in g {
                        if !v.is_null() {
                            perms.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            json!({"permissions": perms, "scope": "turn"})
        }
        "item/tool/requestUserInput" => {
            let mut out = Map::new();
            for (q, ans) in answers.into_iter().flatten() {
                if let Some(id) = ask.qids.get(q).filter(|id| !id.is_empty()) {
                    out.insert(id.clone(), json!({"answers": ans.split(", ").collect::<Vec<_>>()}));
                }
            }
            json!({"answers": out})
        }
        _ => Value::Null,
    };
    Some((ask.id, result))
}

/// codex.go launch: replays the turns a resumed thread returns, when the
/// agent has at most its first entry. Returns whether it replayed.
pub fn replay_turns<S: Session + ?Sized>(st: &mut CodexState, a: &mut S, turns: &[ThreadTurn]) {
    a.set_replaying(true);
    for t in turns {
        for it in t.items.iter().flatten() {
            st.item(a, it, true);
        }
    }
    a.set_replaying(false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shim::State;
    use crate::testkit::Mock;

    #[test]
    fn policies_by_mode() {
        assert_eq!(codex_policy("plan").1, "read-only");
        assert_eq!(codex_policy("bypassPermissions").0, "never");
        assert_eq!(codex_policy("auto").0, "on-request");
        assert_eq!(codex_policy("").0, "untrusted");
        let m = Meta { mode: "acceptEdits".into(), ..Default::default() };
        assert_eq!(codex_policy_for(&m, true).1, json!({"type": "dangerFullAccess"}));
        assert_eq!(codex_policy_for(&m, false).1["type"], "workspaceWrite");
        let talk = Meta { mode: "bypassPermissions".into(), about: Some(Default::default()), ..Default::default() };
        assert_eq!(codex_policy_for(&talk, false), ("never", json!({"type": "readOnly", "networkAccess": false})));
    }

    #[test]
    fn start_params() {
        let m = Meta { cwd: "/w".into(), model: "gpt".into(), effort: "high".into(), ..Default::default() };
        let p = Value::Object(codex_start_params(&m, "http://x/mcp", true, "SP"));
        assert_eq!(p, json!({"cwd": "/w", "approvalPolicy": "untrusted", "sandbox": "danger-full-access", "model": "gpt",
            "config": {"model_reasoning_effort": "high", "mcp_servers": {"switchboard": {"url": "http://x/mcp"}}, "developer_instructions": "SP"}}));
        let bare = Meta { cwd: "/w".into(), about: Some(Default::default()), ..Default::default() };
        assert_eq!(Value::Object(codex_start_params(&bare, "", false, "SP")), json!({"cwd": "/w", "approvalPolicy": "never", "sandbox": "read-only"}));
        let p = Value::Object(codex_params(&bare, "", false, "SP", None, "Be brief"));
        assert_eq!(p["config"], json!({"developer_instructions": "Be brief"}));
        let p = Value::Object(codex_params(&bare, "", false, "SP", Some("DP"), "x"));
        assert!(p.get("config").is_none());
    }

    #[test]
    fn input_and_turn_start() {
        assert_eq!(codex_input("", &[]), vec![json!({"type": "text", "text": "", "text_elements": []})]);
        assert_eq!(codex_input("", &["/i.png".into()]), vec![json!({"type": "localImage", "path": "/i.png"})]);
        let p = turn_start_params("th", "never", json!({}), vec![], "low");
        assert_eq!(p["effort"], "low");
        assert!(needs_login(&json!({"account": null, "requiresOpenaiAuth": true})));
        assert!(!needs_login(&json!({"account": {"type": "chatgpt"}, "requiresOpenaiAuth": true})));
        let r: ThreadResult = serde_json::from_value(json!({"thread": {"id": "th1", "turns": null}})).unwrap();
        assert_eq!(r.thread.id, "th1");
    }

    #[test]
    fn commands_lose_their_shell() {
        assert_eq!(codex_command("/bin/zsh -lc 'make test'"), "make test");
        assert_eq!(codex_command("sh -c \"ls\""), "ls");
        assert_eq!(codex_command("ls -la"), "ls -la");
    }

    #[test]
    fn items_become_tools() {
        let mut st = CodexState::default();
        let mut a = Mock { state: State::Starting, ..Default::default() };
        let cmd = json!({"type": "commandExecution", "id": "c1", "command": "bash -lc 'cargo test'", "commandActions": []});
        assert!(st.item(&mut a, &cmd, false));
        assert_eq!(a.entries[0].tool, "Bash");
        assert_eq!(a.entries[0].text, "cargo test");
        let mut done = cmd.clone();
        done["status"] = json!("failed");
        done["aggregatedOutput"] = json!("boom");
        assert!(st.item(&mut a, &done, true));
        assert_eq!(a.entries.len(), 1);
        assert_eq!(a.events, vec!["end c1 true boom"]);
        let read = json!({"type": "commandExecution", "id": "c2", "command": "cat x", "commandActions": [{"type": "read", "path": "/x"}]});
        st.item(&mut a, &read, false);
        assert_eq!((a.entries[1].tool.as_str(), a.entries[1].text.as_str()), ("Read", "/x"));
        let fc = json!({"type": "fileChange", "id": "f1", "status": "declined", "changes": [{"path": "/a", "diff": "d1"}, {"path": "/b", "diff": "d2"}]});
        st.item(&mut a, &fc, true);
        assert_eq!(st.files["f1"], "/a, /b");
        assert_eq!(a.events.last().unwrap(), "end f1 true Declined");
        let fc2 = json!({"type": "fileChange", "id": "f2", "status": "completed", "changes": [{"path": "/a", "diff": "d1"}, {"path": "/b", "diff": "d2"}]});
        st.item(&mut a, &fc2, true);
        assert_eq!(a.events.last().unwrap(), "end f2 false d1d2");
        assert!(st.item(&mut a, &json!({"type": "reasoning"}), false));
        assert_eq!(a.activity, "Thinking");
        assert!(st.item(&mut a, &json!({"type": "agentMessage", "text": "hi"}), true));
        assert!(!st.item(&mut a, &json!({"type": "agentMessage", "text": "partial"}), false));
        assert_eq!(a.texts(EntryKind::Assistant), vec!["hi"]);
        assert!(!st.item(&mut a, &json!({"type": "userMessage", "content": [{"text": "q"}]}), true));
        assert!(a.texts(EntryKind::User).is_empty());
        let mcp = json!({"type": "mcpToolCall", "id": "m1", "server": "switchboard", "tool": "list"});
        st.item(&mut a, &mcp, false);
        assert_eq!(a.entries.last().unwrap().tool, "switchboard.list");
    }

    #[test]
    fn replayed_thread() {
        let mut st = CodexState::default();
        let mut a = Mock::default();
        let turns: Vec<ThreadTurn> = serde_json::from_value(json!([{"items": [
            {"type": "userMessage", "content": [{"type": "text", "text": "Find it"}]},
            {"type": "agentMessage", "text": "Found"}]}])).unwrap();
        replay_turns(&mut st, &mut a, &turns);
        assert_eq!(a.texts(EntryKind::User), vec!["Find it"]);
        assert_eq!(a.texts(EntryKind::Assistant), vec!["Found"]);
        assert!(!a.replaying);
    }

    #[test]
    fn notes_filter_by_thread_and_end_turns() {
        assert_eq!(classify_note("item/started", json!({"threadId": "other"}), "th1"), Note::Ignore);
        assert!(matches!(classify_note("turn/completed", json!({"threadId": "th1"}), "th1"), Note::Event(..)));
        assert!(matches!(classify_note("account/rateLimits/updated", json!({}), "th1"), Note::Limits(_)));
        let mut st = CodexState::default();
        let mut a = Mock::default();
        let mut turn = String::new();
        apply_note(&mut st, &mut a, "turn/started", &json!({"turn": {"id": "tu1"}}), &mut |t| turn = t.into());
        assert_eq!(turn, "tu1");
        apply_note(&mut st, &mut a, "turn/completed", &json!({"turn": {"status": "failed"}}), &mut |_| {});
        apply_note(&mut st, &mut a, "turn/completed", &json!({"turn": {"status": "failed", "error": {"message": "quota"}}}), &mut |_| {});
        apply_note(&mut st, &mut a, "turn/completed", &json!({"turn": {"status": "completed"}}), &mut |_| {});
        assert_eq!(a.turn_ends, vec!["The turn failed.", "quota", ""]);
    }

    fn ask(method: &str, params: Value) -> Pending {
        match request(method, json!(0), &params, &|id| if id == "f1" { "/a".into() } else { String::new() }) {
            Request::Ask(p) => p,
            _ => panic!("not an ask"),
        }
    }

    #[test]
    fn approvals_and_answers() {
        let p = ask("item/commandExecution/requestApproval", json!({"command": "zsh -lc 'make test'"}));
        assert_eq!((p.tool.as_str(), p.summary.as_str(), p.can_always, p.req_id.as_str()), ("Bash", "make test", true, "0"));
        assert_eq!(Value::Object(p.input.clone()), json!({"command": "make test"}));
        assert_eq!(answer(&p, true, false, None, "").unwrap(), (json!(0), json!({"decision": "accept"})));
        assert_eq!(answer(&p, true, true, None, "").unwrap().1, json!({"decision": "acceptForSession"}));
        assert_eq!(answer(&p, false, false, None, "why").unwrap().1, json!({"decision": "decline"}));

        assert_eq!(ask("item/fileChange/requestApproval", json!({"itemId": "f1"})).summary, "/a");
        assert_eq!(ask("item/fileChange/requestApproval", json!({"itemId": "f9", "grantRoot": "/r"})).summary, "/r");

        let p = ask("execCommandApproval", json!({"command": ["git", "push"]}));
        assert_eq!(p.summary, "git push");
        assert_eq!(answer(&p, true, true, None, "").unwrap().1, json!({"decision": "approved_for_session"}));
        assert_eq!(answer(&p, true, false, None, "").unwrap().1, json!({"decision": "approved"}));
        assert_eq!(answer(&p, false, false, None, "").unwrap().1, json!({"decision": {"denied": {"rejection": "The user declined this."}}}));

        let p = ask("item/permissions/requestApproval", json!({"reason": "net", "permissions": {"network": {"on": true}, "fs": null}}));
        assert!(!p.can_always);
        assert_eq!(answer(&p, true, false, None, "").unwrap().1, json!({"permissions": {"network": {"on": true}}, "scope": "turn"}));
        assert_eq!(answer(&p, false, false, None, "").unwrap().1, json!({"permissions": {}, "scope": "turn"}));

        let p = ask("item/tool/requestUserInput", json!({"questions": [{"id": "q1", "question": "Colour?", "header": "C",
            "options": [{"label": "Blue", "description": "b"}, {"label": "Red"}]}]}));
        assert_eq!(p.tool, "AskUserQuestion");
        assert_eq!(p.questions[0].options[1].label, "Red");
        let mut ans = BTreeMap::new();
        ans.insert("Colour?".to_string(), "Blue, Red".to_string());
        ans.insert("Unknown?".to_string(), "x".to_string());
        assert_eq!(answer(&p, true, false, Some(&ans), "").unwrap().1, json!({"answers": {"q1": {"answers": ["Blue", "Red"]}}}));

        assert!(matches!(request("mcpServer/elicitation/request", json!(1), &json!({}), &|_| String::new()),
            Request::Reply(v) if v == json!({"action": "decline", "content": null, "_meta": null})));
        assert!(matches!(request("x/y", json!(1), &json!({}), &|_| String::new()), Request::ReplyError(e) if e == "switchboard does not handle x/y"));
        assert!(answer(&Pending::default(), true, false, None, "").is_none());
    }
}
