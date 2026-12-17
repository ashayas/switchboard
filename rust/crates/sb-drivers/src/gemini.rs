//! Port of gemini.go: the gemini CLI's ACP (Agent Client Protocol) over
//! JSON-RPC with `"jsonrpc":"2.0"` envelopes.

use crate::session::Session;
use crate::shim::{Entry, EntryKind, Image, Pending};
use crate::util::*;
use base64::Engine;
use serde_json::{json, Value};

/// gemini.go geminiMode: ACP mode id for a permission mode.
pub fn gemini_mode(mode: &str) -> &'static str {
    match mode {
        "acceptEdits" | "auto" => "autoEdit",
        "plan" => "plan",
        "bypassPermissions" => "yolo",
        _ => "default",
    }
}

/// gemini.go geminiServers: the MCP servers for session/new and session/load.
pub fn gemini_servers(url: &str, http: bool) -> Value {
    if url.is_empty() || !http {
        return json!([]);
    }
    json!([{"type": "http", "name": "switchboard", "url": url, "headers": []}])
}

/// The argv after the binary.
pub fn gemini_args(model: &str) -> Vec<String> {
    let mut a = vec!["--acp".to_string()];
    if !model.is_empty() {
        a.extend(["-m".to_string(), model.to_string()]);
    }
    a
}

pub fn initialize_params() -> Value {
    json!({"protocolVersion": 1, "clientCapabilities": {}, "clientInfo": {"name": "switchboard", "version": "0.1"}})
}

/// initialize result: whether the agent takes HTTP MCP servers.
pub fn mcp_http(raw: &Value) -> bool {
    vbool(vobj(vobj(raw, "agentCapabilities"), "mcpCapabilities"), "http")
}

/// The error to show when session/new fails.
pub fn session_new_error(err: &str, host: &str, terminal_cmd: &str) -> String {
    if err.contains("missing or not configured") || err.contains("auth") {
        if !host.is_empty() {
            return format!("Gemini is not logged in on {host}. Run `{terminal_cmd}` in a terminal once to log in, or set GEMINI_API_KEY in the host's shell profile, then send again.");
        }
        return "Gemini is not logged in. Run `gemini` in a terminal once to log in, or set GEMINI_API_KEY, then send again.".into();
    }
    format!("start a Gemini session: {err}")
}

pub const PLAN_REFUSED: &str =
    "Gemini would not switch to plan mode, so this conversation could edit files. It was not started.";

pub fn mode_refused(mode: &str) -> String {
    format!("Gemini would not switch to {mode} here, so it asks first. Gemini only allows that mode in a folder you have trusted in the gemini CLI.")
}

/// attach.go geminiPrompt: the prompt content blocks.
pub fn gemini_prompt(text: &str, imgs: &[Image]) -> Value {
    let text = if text.starts_with('/') || text.starts_with('$') { format!(" {text}") } else { text.to_string() };
    let mut out = Vec::new();
    if !text.is_empty() || imgs.is_empty() {
        out.push(json!({"type": "text", "text": text}));
    }
    for im in imgs {
        out.push(json!({"type": "image", "mimeType": im.kind, "data": base64::engine::general_purpose::STANDARD.encode(&im.data)}));
    }
    Value::Array(out)
}

/// The error text for a finished session/prompt call. None when the
/// process exited (nothing to report).
pub fn prompt_done_error(err: Option<&str>, exited: bool, result: &Value) -> Option<String> {
    if exited {
        return None;
    }
    if let Some(e) = err {
        return Some(e.to_string());
    }
    Some(
        match vstr(result, "stopReason") {
            "max_tokens" => "Gemini ran out of context.",
            "max_turn_requests" => "Gemini stopped after too many steps in one turn.",
            "refusal" => "Gemini refused.",
            _ => "",
        }
        .to_string(),
    )
}

/// gemini.go geminiTool: name, summary and station of a tool call.
pub fn gemini_tool(call: &Value) -> (&'static str, String, &'static str) {
    let kind = vstr(call, "kind");
    let title = vstr(call, "title");
    let path = varr(call, "locations").first().map(|l| vstr(l, "path")).unwrap_or("");
    let target = if path.is_empty() { one_line(title) } else { short_path(path) };
    match kind {
        "read" => ("Read", target, "Read"),
        "search" => ("Grep", one_line(title), "Read"),
        "edit" => ("Edit", target, "Code"),
        "delete" => ("Delete", target, "Code"),
        "move" => ("Move", target, "Code"),
        "execute" => ("Bash", one_line(title), command_station(title)),
        "fetch" => ("WebFetch", one_line(title), "Read"),
        "think" => ("Agent", one_line(title), "Think"),
        _ => ("Tool", one_line(title), "Run"),
    }
}

/// gemini.go geminiContent: a tool call's text output.
pub fn gemini_content(call: &Value) -> String {
    let mut b = String::new();
    for c in varr(call, "content") {
        if is(c, "type", "content") {
            b.push_str(vstr(vobj(c, "content"), "text"));
            b.push('\n');
        }
    }
    b
}

/// attach.go geminiReplayUser.
pub fn replay_user<S: Session + ?Sized>(a: &S, content: &Value) -> Option<Entry> {
    match content.get("type").and_then(Value::as_str) {
        Some("text") => {
            let t = vstr(content, "text");
            (!t.is_empty()).then(|| Entry { kind: EntryKind::User, text: t.into(), ..Default::default() })
        }
        Some("image") => {
            let data = base64::engine::general_purpose::STANDARD.decode(vstr(content, "data")).ok()?;
            let im = a.new_image(data)?;
            Some(Entry { kind: EntryKind::User, images: vec![im], ..Default::default() })
        }
        _ => None,
    }
}

/// geminiAsk, kept in Pending.raw as JSON: `{"id":..,"options":[..]}`.
pub fn permission_pending(id: Value, params: &Value) -> Pending {
    let call = vobj(params, "toolCall");
    let (name, sum, _) = gemini_tool(call);
    let options: Vec<Value> = varr(params, "options").iter().filter(|o| o.is_object()).cloned().collect();
    let can_always = options.iter().any(|o| is(o, "kind", "allow_always"));
    let req_id = match &id {
        Value::String(s) => serde_json::to_string(s).unwrap_or_default(),
        v => v.to_string(),
    };
    Pending {
        req_id,
        tool: name.into(),
        input: if name == "Bash" { as_map(&json!({"command": sum})) } else { Default::default() },
        summary: sum,
        can_always,
        raw: Some(json!({"gemini": true, "id": id, "options": options})),
        ..Default::default()
    }
}

/// Whether a pending prompt is gemini's (has a geminiAsk).
pub fn is_gemini_ask(p: &Pending) -> bool {
    p.raw.as_ref().is_some_and(|r| vbool(r, "gemini"))
}

/// The request id of a gemini prompt.
pub fn ask_id(p: &Pending) -> Value {
    p.raw.as_ref().and_then(|r| r.get("id")).cloned().unwrap_or(Value::Null)
}

pub fn cancelled() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}

/// gemini.go answer: the reply result, with the request id. None when the
/// prompt is not gemini's.
pub fn answer(p: &Pending, allow: bool, always: bool) -> Option<(Value, Value)> {
    if !is_gemini_ask(p) {
        return None;
    }
    let raw = p.raw.as_ref()?;
    let want: [&str; 2] = match (allow, always) {
        (false, _) => ["reject_once", "reject_always"],
        (true, false) => ["allow_once", "allow_always"],
        (true, true) => ["allow_always", "allow_once"],
    };
    for k in want {
        for o in varr(raw, "options") {
            if is(o, "kind", k) {
                let opt = o.get("optionId").cloned().unwrap_or(Value::Null);
                return Some((ask_id(p), json!({"outcome": {"outcome": "selected", "optionId": opt}})));
            }
        }
    }
    Some((ask_id(p), cancelled()))
}

/// Driver-private state (geminiDriver).
#[derive(Debug, Default)]
pub struct GeminiState {
    /// Agent message chunks not yet said.
    pub msg: String,
    /// session/load is replaying the conversation.
    pub loading: bool,
    /// Instructions to prepend to the first prompt of a new session.
    pub intro: String,
}

impl GeminiState {
    pub fn flush<S: Session + ?Sized>(&mut self, a: &mut S) {
        if !self.msg.is_empty() {
            let m = std::mem::take(&mut self.msg);
            a.say(&m);
        }
    }

    /// gemini.go send: the text with the intro prepended, once.
    pub fn take_intro(&mut self, text: &str) -> String {
        if self.intro.is_empty() {
            return text.to_string();
        }
        format!("{}\n\n{text}", std::mem::take(&mut self.intro))
    }

    /// gemini.go update: one session/update notification.
    pub fn update<S: Session + ?Sized>(&mut self, a: &mut S, up: &Value, dispatcher_prompt: &str) -> bool {
        let text = || vstr(vobj(up, "content"), "text").to_string();
        match vstr(up, "sessionUpdate") {
            "user_message_chunk" => {
                if self.loading {
                    self.flush(a);
                    if let Some(mut e) = replay_user(a, up.get("content").unwrap_or(&NULL)) {
                        let lead = format!("{dispatcher_prompt}\n\n");
                        if let Some(rest) = e.text.strip_prefix(&lead) {
                            e.text = rest.to_string();
                        }
                        a.add_entry(e);
                    }
                }
                false
            }
            "agent_message_chunk" => {
                if vobj(up, "_meta").get("reset") == Some(&Value::Bool(true)) {
                    self.msg.clear();
                }
                self.msg.push_str(&text());
                if !a.replaying() && a.activity() != "Writing" {
                    a.set_activity("Writing");
                    a.live();
                    return true;
                }
                false
            }
            "agent_thought_chunk" => {
                self.flush(a);
                if a.activity() != "Thinking" {
                    a.think();
                    return true;
                }
                false
            }
            "tool_call" => {
                self.flush(a);
                let id = vstr(up, "toolCallId");
                let (name, sum, station) = gemini_tool(up);
                if !a.has_tool(id) {
                    a.tool_start(id, name, &sum, station);
                }
                self.finish(a, id, up);
                true
            }
            "tool_call_update" => self.finish(a, vstr(up, "toolCallId"), up),
            _ => false,
        }
    }

    fn finish<S: Session + ?Sized>(&mut self, a: &mut S, id: &str, up: &Value) -> bool {
        let status = vstr(up, "status");
        if status != "completed" && status != "failed" {
            return false;
        }
        a.set_gemini_diffs(id, up);
        a.tool_end(id, &gemini_content(up), status == "failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::Mock;

    #[test]
    fn modes_servers_args() {
        assert_eq!(gemini_mode("auto"), "autoEdit");
        assert_eq!(gemini_mode("bypassPermissions"), "yolo");
        assert_eq!(gemini_mode(""), "default");
        assert_eq!(gemini_servers("u", false), json!([]));
        assert_eq!(gemini_servers("u", true), json!([{"type": "http", "name": "switchboard", "url": "u", "headers": []}]));
        assert_eq!(gemini_args("pro"), vec!["--acp", "-m", "pro"]);
        assert!(mcp_http(&json!({"agentCapabilities": {"mcpCapabilities": {"http": true}}})));
        assert!(session_new_error("auth required", "", "").starts_with("Gemini is not logged in. Run"));
        assert!(session_new_error("auth", "box", "ssh box gemini").contains("on box. Run `ssh box gemini`"));
        assert_eq!(session_new_error("boom", "", ""), "start a Gemini session: boom");
    }

    #[test]
    fn prompts_escape_commands() {
        assert_eq!(gemini_prompt("/help", &[]), json!([{"type": "text", "text": " /help"}]));
        let im = Image { kind: "image/png".into(), data: b"ab".to_vec(), ..Default::default() };
        assert_eq!(gemini_prompt("", &[im]), json!([{"type": "image", "mimeType": "image/png", "data": "YWI="}]));
        assert_eq!(prompt_done_error(None, false, &json!({"stopReason": "refusal"})).unwrap(), "Gemini refused.");
        assert_eq!(prompt_done_error(None, false, &json!({"stopReason": "end_turn"})).unwrap(), "");
        assert_eq!(prompt_done_error(Some("x"), false, &Value::Null).unwrap(), "x");
        assert_eq!(prompt_done_error(Some("x"), true, &Value::Null), None);
    }

    #[test]
    fn tools() {
        let c = json!({"kind": "edit", "title": "Edit a", "locations": [{"path": "/a/b"}]});
        assert_eq!(gemini_tool(&c), ("Edit", "/a/b".to_string(), "Code"));
        assert_eq!(gemini_tool(&json!({"kind": "execute", "title": "npm test"})), ("Bash", "npm test".to_string(), "Test"));
        assert_eq!(gemini_tool(&json!({"kind": "other", "title": "x"})).0, "Tool");
        assert_eq!(gemini_content(&json!({"content": [{"type": "content", "content": {"text": "a"}}, {"type": "diff"}]})), "a\n");
    }

    #[test]
    fn a_streamed_turn() {
        let mut st = GeminiState { intro: "Rules".into(), ..Default::default() };
        assert_eq!(st.take_intro("hi"), "Rules\n\nhi");
        assert_eq!(st.take_intro("again"), "again");
        let mut a = Mock::default();
        assert!(st.update(&mut a, &json!({"sessionUpdate": "agent_message_chunk", "content": {"text": "Hel"}}), "DP"));
        assert!(!st.update(&mut a, &json!({"sessionUpdate": "agent_message_chunk", "content": {"text": "lo"}}), "DP"));
        assert!(st.update(&mut a, &json!({"sessionUpdate": "agent_thought_chunk"}), "DP"));
        assert_eq!(a.texts(EntryKind::Assistant), vec!["Hello"]);
        st.update(&mut a, &json!({"sessionUpdate": "agent_message_chunk", "content": {"text": "junk"}}), "DP");
        st.update(&mut a, &json!({"sessionUpdate": "agent_message_chunk", "_meta": {"reset": true}, "content": {"text": "Done"}}), "DP");
        assert!(st.update(&mut a, &json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "kind": "execute", "title": "ls", "status": "pending"}), "DP"));
        assert_eq!(a.texts(EntryKind::Assistant), vec!["Hello", "Done"]);
        assert!(!st.update(&mut a, &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress"}), "DP"));
        assert!(st.update(&mut a, &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "failed",
            "content": [{"type": "content", "content": {"text": "nope"}}]}), "DP"));
        assert_eq!(a.events, vec!["end t1 true nope"]);
        assert_eq!(a.diffs, vec!["gemini t1"]);
    }

    #[test]
    fn loading_replays_user_messages() {
        let mut st = GeminiState { loading: true, ..Default::default() };
        let mut a = Mock { replaying: true, ..Default::default() };
        st.update(&mut a, &json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "DP\n\nFind it"}}), "DP");
        st.update(&mut a, &json!({"sessionUpdate": "agent_message_chunk", "content": {"text": "Found"}}), "DP");
        st.update(&mut a, &json!({"sessionUpdate": "user_message_chunk", "content": {"type": "image", "data": "YWI="}}), "DP");
        assert_eq!(a.texts(EntryKind::User), vec!["Find it", ""]);
        assert_eq!(a.texts(EntryKind::Assistant), vec!["Found"]);
        st.loading = false;
        st.update(&mut a, &json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "x"}}), "DP");
        assert_eq!(a.entries.len(), 3);
    }

    #[test]
    fn permissions() {
        let params = json!({"toolCall": {"kind": "execute", "title": "rm x"}, "options": [
            {"kind": "allow_once", "optionId": "o1"}, {"kind": "allow_always", "optionId": "o2"}, {"kind": "reject_once", "optionId": "o3"}]});
        let p = permission_pending(json!(5), &params);
        assert_eq!((p.req_id.as_str(), p.tool.as_str(), p.can_always), ("5", "Bash", true));
        assert_eq!(Value::Object(p.input.clone()), json!({"command": "rm x"}));
        let pick = |allow, always| answer(&p, allow, always).unwrap().1["outcome"]["optionId"].clone();
        assert_eq!(pick(true, false), "o1");
        assert_eq!(pick(true, true), "o2");
        assert_eq!(pick(false, false), "o3");
        let only = permission_pending(json!("a"), &json!({"toolCall": {"kind": "read"}, "options": [{"kind": "allow_once", "optionId": "x"}]}));
        assert_eq!(only.req_id, "\"a\"");
        assert!(!only.can_always);
        assert_eq!(answer(&only, false, false).unwrap(), (json!("a"), cancelled()));
        assert!(answer(&Pending::default(), true, true).is_none());
    }
}
