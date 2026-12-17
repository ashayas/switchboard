//! Port of claude.go: the claude CLI's stream-json protocol.
//!
//! Wire format (one JSON object per line, both ways):
//! - we write `{"type":"user","message":{...}}`, `control_request`s
//!   (interrupt, set_permission_mode, apply_flag_settings, get_settings,
//!   initialize) and `control_response`s to its `can_use_tool` requests;
//! - it writes `system`, `assistant`, `user`, `result`, `rate_limit_event`,
//!   `conversation_reset`, `control_request` and `control_response` lines.

use crate::session::Session;
use crate::shim::{Entry, EntryKind, Image, Meta, Pending, Question, State, Sub};
use crate::util::*;
use base64::Engine;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Map, Value};

/// widget_agent.go widgetToolFull.
pub const WIDGET_TOOL_FULL: &str = "mcp__switchboard__show_widget";

/// talk.go talkBlocked: tools a talk session may not use.
pub const TALK_BLOCKED: &str = "Bash,Edit,MultiEdit,Write,NotebookEdit,ExitPlanMode";

/// claude.go claudeArgs: the argv after the binary. `extra` is the MCP and
/// other per-session flags.
pub fn claude_args(m: &Meta, extra: &[String]) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--replay-user-messages",
        "--permission-prompt-tool",
        "stdio",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut flag = |k: &str, v: &str| {
        if !v.is_empty() {
            args.push(k.into());
            args.push(v.into());
        }
    };
    flag("--permission-mode", &m.mode);
    flag("--model", &m.model);
    flag("--effort", &m.effort);
    args.extend(extra.iter().cloned());
    if m.about.is_some() {
        args.extend(["--strict-mcp-config", "--disallowedTools", TALK_BLOCKED].map(String::from));
    }
    if m.launched {
        args.extend(["--resume".to_string(), m.id.clone()]);
    } else {
        args.extend(["--session-id".to_string(), m.id.clone()]);
    }
    args
}

/// claude.go launch: refuses bypass mode where claude runs as root.
pub fn bypass_as_root_error(host: &str) -> String {
    format!("Claude refuses bypass mode as root, and {host} runs commands as root; set a user for it in Settings > Hosts, or pick another mode")
}

/// The temp MCP config file in argv (`--mcp-config <file>`), which the
/// launcher removes when a local process exits.
pub fn mcp_config_arg(args: &[String]) -> Option<&str> {
    let i = args.iter().position(|a| a == "--mcp-config")?;
    args.get(i + 1).map(String::as_str)
}

// ---------------------------------------------------------------------------
// Messages we write.

/// attach.go claudeUserMessage.
pub fn user_message(text: &str, imgs: &[Image]) -> Value {
    let content = if imgs.is_empty() {
        Value::String(text.into())
    } else {
        let mut blocks: Vec<Value> = imgs
            .iter()
            .map(|im| {
                json!({"type": "image", "source": {
                    "type": "base64", "media_type": im.kind,
                    "data": base64::engine::general_purpose::STANDARD.encode(&im.data)}})
            })
            .collect();
        if !text.is_empty() {
            blocks.push(json!({"type": "text", "text": text}));
        }
        Value::Array(blocks)
    };
    json!({"type": "user", "message": {"role": "user", "content": content}})
}

/// A control_request line with a fresh request id.
pub fn control_request(req: Value) -> Value {
    control_request_id(&new_id(), req)
}

pub fn control_request_id(id: &str, req: Value) -> Value {
    json!({"type": "control_request", "request_id": id, "request": req})
}

pub fn interrupt_request() -> Value {
    json!({"subtype": "interrupt"})
}

pub fn set_mode_request(mode: &str) -> Value {
    json!({"subtype": "set_permission_mode", "mode": mode})
}

/// claude.go setEffort writes these two requests in order.
pub fn set_effort_requests(effort: &str) -> [Value; 2] {
    [
        json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": effort}}),
        json!({"subtype": "get_settings"}),
    ]
}

pub fn get_settings_request() -> Value {
    json!({"subtype": "get_settings"})
}

/// claude.go answer: the control_response to a can_use_tool request.
pub fn answer_response(
    p: &Pending,
    allow: bool,
    always: bool,
    answers: Option<&std::collections::BTreeMap<String, String>>,
    reason: &str,
) -> Value {
    let resp = if allow {
        let mut input = Value::Object(p.input.clone());
        if let Some(answers) = answers {
            let mut m = p.input.clone();
            m.insert("answers".into(), json!(answers));
            input = Value::Object(m);
        }
        let mut r = Map::new();
        r.insert("behavior".into(), json!("allow"));
        r.insert("updatedInput".into(), input);
        if always && !p.suggestions.is_empty() {
            let perms: Vec<Value> = p
                .suggestions
                .iter()
                .filter_map(|s| s.as_object())
                .map(|m| {
                    let mut c = m.clone();
                    c.insert("destination".into(), json!("session"));
                    Value::Object(c)
                })
                .collect();
            // Go appends to a nil slice: no map suggestions marshal as null.
            r.insert(
                "updatedPermissions".into(),
                if perms.is_empty() { Value::Null } else { Value::Array(perms) },
            );
        }
        Value::Object(r)
    } else {
        let reason = if reason.is_empty() { "The user declined this." } else { reason };
        json!({"behavior": "deny", "message": reason})
    };
    json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": p.req_id, "response": resp}})
}

/// The error answer to a control_request switchboard does not handle.
pub fn unhandled_response(request_id: &str, subtype: &Value) -> Value {
    let what = match subtype {
        Value::Null => "<nil>".to_string(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    json!({"type": "control_response", "response": {
        "subtype": "error", "request_id": request_id,
        "error": format!("switchboard does not handle {what}")}})
}

// ---------------------------------------------------------------------------
// Pure readers.

/// claude.go claudeStation.
pub fn claude_station(tool: &str, input: &Value) -> &'static str {
    match tool {
        "Read" | "Grep" | "Glob" | "LS" | "WebFetch" | "WebSearch" | "NotebookRead" | "ToolSearch" => "Read",
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => "Code",
        "Bash" | "BashOutput" | "Monitor" => command_station(vstr(input, "command")),
        _ => "Think",
    }
}

/// claude.go claudeSummary.
pub fn claude_summary(name: &str, input: &Value) -> String {
    let s = |k| vstr(input, k);
    match name {
        "Bash" => return one_line(s("command")),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            return short_path(&format!("{}{}", s("file_path"), s("notebook_path")))
        }
        "Grep" | "Glob" => return one_line(s("pattern")),
        "WebFetch" => return s("url").to_string(),
        "WebSearch" => return one_line(s("query")),
        "Task" | "Agent" => return one_line(s("description")),
        "Skill" => return s("skill").to_string(),
        "AskUserQuestion" => return String::new(),
        _ => {}
    }
    for k in ["description", "command", "file_path", "path", "query", "url", "prompt"] {
        if !s(k).is_empty() {
            return one_line(s(k));
        }
    }
    String::new()
}

/// claude.go resultText: a tool_result's content as text.
pub fn result_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(v) => {
            let mut b = String::new();
            for x in v {
                if let Some(t) = x.get("text").and_then(Value::as_str) {
                    b.push_str(t);
                    b.push('\n');
                }
            }
            b
        }
        _ => String::new(),
    }
}

/// claude.go toolResult.
pub fn tool_result(m: &Value) -> &Value {
    match m.get("tool_use_result") {
        Some(v @ Value::Object(_)) => v,
        _ => vobj(m, "toolUseResult"),
    }
}

/// claude.go claudeQuestions.
pub fn claude_questions(input: &Value) -> Vec<Question> {
    match input.get("questions") {
        Some(v @ Value::Array(_)) => serde_json::from_value(v.clone()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

static SLUG_RE: Lazy<Regex> = Lazy::new(|| Regex::new("[^a-zA-Z0-9]").unwrap());

/// claude.go claudeProjectDirIn: where claude keeps a folder's transcripts.
pub fn claude_project_dir_in(conf: &str, real_cwd: &str) -> String {
    std::path::Path::new(conf)
        .join("projects")
        .join(SLUG_RE.replace_all(real_cwd, "-").as_ref())
        .to_string_lossy()
        .into_owned()
}

/// claude.go claudeProjectDirOn: the same with forward slashes, for hosts.
pub fn claude_project_dir_on(conf: &str, real_cwd: &str) -> String {
    let base = conf.trim_end_matches('/');
    let joined = format!("{base}/projects/{}", SLUG_RE.replace_all(real_cwd, "-"));
    clean_slash(&joined)
}

/// path.Clean for the simple absolute/relative paths claude dirs are.
fn clean_slash(p: &str) -> String {
    let abs = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !abs {
                    out.push("..");
                }
            }
            x => out.push(x),
        }
    }
    let s = out.join("/");
    match (abs, s.is_empty()) {
        (true, _) => format!("/{s}"),
        (false, true) => ".".into(),
        _ => s,
    }
}

/// claude.go claudeConfigDir for the local machine: CLAUDE_CONFIG_DIR from
/// the account's env, then the process env, else ~/.claude.
pub fn local_config_dir(account_env: &[String]) -> String {
    for kv in account_env {
        if let Some(v) = kv.strip_prefix("CLAUDE_CONFIG_DIR=") {
            if !v.is_empty() {
                return expand_home(v);
            }
        }
    }
    if let Ok(d) = std::env::var("CLAUDE_CONFIG_DIR") {
        if !d.is_empty() {
            return expand_home(&d);
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    std::path::Path::new(&home).join(".claude").to_string_lossy().into_owned()
}

fn expand_home(p: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    if p == "~" {
        return home;
    }
    match p.strip_prefix("~/") {
        Some(rest) => std::path::Path::new(&home).join(rest).to_string_lossy().into_owned(),
        None => p.to_string(),
    }
}

/// claude.go lineTime: a transcript line's RFC 3339 timestamp, unix nanos.
pub fn line_time(m: &Value) -> Option<i128> {
    let ts = vstr(m, "timestamp");
    time::OffsetDateTime::parse(ts, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|t| t.unix_timestamp_nanos())
}

/// attach.go claudeReplayUser: a user message with images, from a transcript.
pub fn replay_user<S: Session + ?Sized>(a: &S, content: &Value) -> Option<Entry> {
    let blocks = content.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut texts = Vec::new();
    let mut imgs = Vec::new();
    let mut had_image = false;
    for blk in blocks {
        match blk.get("type").and_then(Value::as_str) {
            Some("text") => {
                let t = vstr(blk, "text");
                if !t.is_empty() {
                    texts.push(t.to_string());
                }
            }
            Some("image") => {
                had_image = true;
                let s = vstr(vobj(blk, "source"), "data");
                if let Ok(data) = base64::engine::general_purpose::STANDARD.decode(s) {
                    if let Some(im) = a.new_image(data) {
                        imgs.push(im);
                    }
                }
            }
            _ => return None,
        }
    }
    let text = texts.join("\n\n");
    if !had_image || imgs.is_empty() && text.is_empty() || text.starts_with('<') {
        return None;
    }
    Some(Entry { kind: EntryKind::User, text, images: imgs, ..Default::default() })
}

// ---------------------------------------------------------------------------
// Events.

/// claude.go claudeApply: applies one line from claude to the agent and
/// says whether the agent changed. `live_proc` is false during history
/// replay (Go passes a nil proc).
pub fn apply<S: Session + ?Sized>(a: &mut S, live_proc: bool, m: &Value) -> bool {
    let typ = vstr(m, "type");
    let parent = vstr(m, "parent_tool_use_id");
    if !parent.is_empty() {
        return apply_sub(a, parent, m);
    }
    let sub = vstr(m, "subtype");
    match typ {
        "system" => match sub {
            "init" => {
                if a.is_dispatcher() {
                    a.adopt_session(vstr(m, "session_id"));
                }
                if !a.replaying() {
                    a.wake();
                }
                if live_proc {
                    a.write_proc(control_request(get_settings_request()));
                }
                a.live();
                true
            }
            "task_started" | "task_notification" | "background_tasks_changed" => task(a, sub, m),
            "compact_boundary" => a.claude_compacted(m),
            "thinking_tokens" => {
                if a.state() == State::Working && a.activity() != "Thinking" {
                    a.think();
                    return true;
                }
                false
            }
            _ => false,
        },
        "conversation_reset" => {
            if !a.is_dispatcher() {
                return false;
            }
            a.clear_conversation();
            true
        }
        "rate_limit_event" => {
            a.claude_limits(m);
            false
        }
        "assistant" => {
            let msg = vobj(m, "message");
            a.claude_context(msg);
            for blk in varr(msg, "content") {
                match blk.get("type").and_then(Value::as_str) {
                    Some("text") => a.say(vstr(blk, "text")),
                    Some("tool_use") => assistant_tool(a, blk),
                    Some("thinking") => a.think(),
                    _ => {}
                }
            }
            a.live();
            true
        }
        "user" => {
            if a.claude_peer_message(m) {
                return true;
            }
            if vbool(m, "isReplay") {
                return !a.replaying() && a.consumed();
            }
            let msg = vobj(m, "message");
            let mut changed = false;
            for blk in varr(msg, "content") {
                if !is(blk, "type", "tool_result") {
                    continue;
                }
                let id = vstr(blk, "tool_use_id");
                let text = result_text(blk.get("content").unwrap_or(&NULL));
                let mut drop = false;
                if let Some(s) = a.sub(id) {
                    let tur = vobj(m, "tool_use_result");
                    if vbool(tur, "isAsync") {
                        s.bg = true;
                    }
                    let agent = vstr(tur, "agentId");
                    if !agent.is_empty() {
                        s.agent = agent.to_string();
                    }
                    if let Some((_, out)) = text.split_once("Output is being written to: ") {
                        if let Some(first) = out.split_whitespace().next() {
                            s.out = first.strip_suffix('.').unwrap_or(first).to_string();
                        }
                    }
                    drop = !s.bg;
                }
                if drop {
                    a.drop_sub(id);
                }
                let is_err = vbool(blk, "is_error");
                if !is_err {
                    a.set_patch_diff(id, tool_result(m));
                }
                if a.widget_result(id, &text, is_err) {
                    changed = true;
                    continue;
                }
                if a.tool_end(id, &text, is_err) {
                    changed = true;
                }
            }
            changed
        }
        "result" => {
            a.claude_window(m);
            if let Some(c) = vf64(m, "total_cost_usd") {
                a.set_proc_cost(c);
            }
            let mut err_text = String::new();
            if vbool(m, "is_error") {
                err_text = vstr(m, "result").to_string();
                if err_text.is_empty() {
                    err_text = sub.to_string();
                }
            }
            if let Some(at) = a.limit_resume_at(&err_text) {
                a.wait_limit(&err_text, at);
                return true;
            }
            a.turn_end(&err_text);
            true
        }
        "control_response" => {
            let effort = vstr(vobj(vobj(vobj(m, "response"), "response"), "applied"), "effort");
            if effort.is_empty() || effort == a.effort_seen() {
                return false;
            }
            let effort = effort.to_string();
            a.set_effort_seen(&effort);
            true
        }
        "control_request" => {
            let id = vstr(m, "request_id");
            let req = vobj(m, "request");
            if !is(req, "subtype", "can_use_tool") {
                a.write_proc(unhandled_response(id, req.get("subtype").unwrap_or(&NULL)));
                return false;
            }
            a.ask(permission_pending(id, req));
            true
        }
        _ => false,
    }
}

/// The Pending for a can_use_tool request.
pub fn permission_pending(request_id: &str, req: &Value) -> Pending {
    let name = vstr(req, "tool_name");
    let input = match req.get("input") {
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Null,
    };
    let input_map = as_map(&input);
    let suggestions = varr(req, "permission_suggestions").to_vec();
    Pending {
        req_id: request_id.into(),
        tool: name.into(),
        summary: claude_summary(name, &input),
        can_always: !suggestions.is_empty(),
        suggestions,
        questions: if name == "AskUserQuestion" { claude_questions(&input) } else { Vec::new() },
        input: input_map,
        ..Default::default()
    }
}

fn assistant_tool<S: Session + ?Sized>(a: &mut S, blk: &Value) {
    let name = vstr(blk, "name");
    let id = vstr(blk, "id");
    let input = vobj(blk, "input");
    if name == WIDGET_TOOL_FULL {
        a.widget_use(id, input);
        return;
    }
    let sum = claude_summary(name, input);
    a.tool_start(id, name, &sum, claude_station(name, input));
    if name == "Bash" {
        a.shell_command(id, vstr(input, "command"));
    }
    if name == "AskUserQuestion" {
        if let Some(e) = a.tool_entry(id) {
            e.questions = claude_questions(input);
        }
    }
    a.set_edit_diff(id, name, input);
    if vbool(input, "run_in_background") {
        if let Some(e) = a.tool_entry(id) {
            e.bg = true;
        }
    }
    if (name == "Task" || name == "Agent") && (!a.replaying() || a.live_replay()) {
        a.add_sub(Sub { id: id.into(), kind: "agent".into(), desc: sum, ..Default::default() });
    }
}

/// claude.go claudeSub: a line from inside a subagent.
fn apply_sub<S: Session + ?Sized>(a: &mut S, parent: &str, m: &Value) -> bool {
    if a.sub(parent).is_none() {
        return false;
    }
    if is(m, "type", "user") && !a.replaying() {
        a.changes_soon();
    }
    if !is(m, "type", "assistant") {
        return false;
    }
    let mut act = None;
    for blk in varr(vobj(m, "message"), "content") {
        if is(blk, "type", "tool_use") {
            let name = vstr(blk, "name");
            act = Some(format!("{name} {}", claude_summary(name, vobj(blk, "input"))).trim().to_string());
        }
    }
    if let (Some(act), Some(s)) = (act, a.sub(parent)) {
        s.activity = act;
    }
    true
}

/// claude.go claudeTask: background task bookkeeping.
fn task<S: Session + ?Sized>(a: &mut S, sub: &str, m: &Value) -> bool {
    if a.replaying() && !a.live_replay() {
        return false;
    }
    if vbool(m, "owned_by_subagent") {
        return false;
    }
    let str = |k| vstr(m, k);
    match sub {
        "task_started" => {
            let (id, typ) = (str("tool_use_id"), str("task_type"));
            let bg = vbool(m, "is_backgrounded");
            if id.is_empty() {
                return false;
            }
            let existing = a.sub(id).is_some();
            let mut fresh = None;
            if !existing {
                if typ == "local_agent" {
                    fresh = Some(Sub { id: id.into(), kind: "agent".into(), desc: one_line(str("description")), ..Default::default() });
                } else if typ == "local_bash" && bg {
                    let (tool, text) = match a.tool_entry(id) {
                        Some(e) => (e.tool.clone(), Some(e.text.clone())),
                        None => (String::new(), None),
                    };
                    let kind = if tool == "Monitor" { "monitor" } else { "command" };
                    fresh = Some(Sub {
                        id: id.into(),
                        kind: kind.into(),
                        desc: one_line(str("description")),
                        cmd: text.unwrap_or_default(),
                        ..Default::default()
                    });
                } else {
                    return false;
                }
            }
            if bg {
                if let Some(e) = a.tool_entry(id) {
                    e.bg = true;
                }
            }
            match fresh {
                Some(mut s) => {
                    s.task_id = str("task_id").into();
                    s.bg = s.bg || bg;
                    let (kind, desc) = (s.kind.clone(), s.desc.clone());
                    a.add_sub(s);
                    a.sub_started_event(&kind, &desc);
                }
                None => {
                    let s = a.sub(id).expect("checked above");
                    s.task_id = str("task_id").into();
                    s.bg = s.bg || bg;
                }
            }
            true
        }
        "task_notification" => {
            let id = str("tool_use_id");
            let Some(s) = a.sub(id) else { return false };
            if !s.bg {
                a.drop_sub(id);
                return true;
            }
            if !a.replaying() && a.state() == State::Background {
                a.wake();
                return true;
            }
            false
        }
        "background_tasks_changed" => {
            let live: std::collections::HashSet<&str> =
                varr(m, "tasks").iter().filter(|t| t.is_object()).map(|t| vstr(t, "task_id")).collect();
            let mut changed = false;
            for id in a.sub_ids() {
                let gone = match a.sub(&id) {
                    Some(s) => s.bg && !s.task_id.is_empty() && !live.contains(s.task_id.as_str()),
                    None => false,
                };
                if gone {
                    a.drop_sub(&id);
                    changed = true;
                }
            }
            if changed {
                a.settle();
            }
            changed
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// History replay.

/// claude.go claudeReplay.
pub fn replay<S: Session + ?Sized>(a: &mut S, b: &[u8]) {
    replay_until(a, b, None)
}

/// claude.go claudeReplayUntil: replays a transcript, stopping at the first
/// line at or after `until` (unix nanos).
pub fn replay_until<S: Session + ?Sized>(a: &mut S, b: &[u8], until: Option<i128>) {
    a.set_replaying(true);
    for line in b.split(|&c| c == b'\n') {
        let Ok(m) = serde_json::from_slice::<Value>(line) else { continue };
        if !m.is_object() {
            continue;
        }
        if vbool(&m, "isSidechain") {
            continue;
        }
        if let Some(at) = line_time(&m) {
            if until.is_some_and(|u| at >= u) {
                break;
            }
            a.set_last_at(at);
        }
        let n = a.entries_len();
        replay_line(a, &m);
        a.stamp_entries_from(n);
    }
    a.set_state(State::Ended);
    a.set_activity("");
    a.set_replaying(false);
}

/// claude.go claudeReplayLine: one transcript line.
pub fn replay_line<S: Session + ?Sized>(a: &mut S, m: &Value) {
    match m.get("type").and_then(Value::as_str) {
        Some("assistant") => {
            apply(a, false, m);
        }
        Some("system") => {
            if is(m, "subtype", "compact_boundary") {
                a.claude_compacted(m);
            }
        }
        Some("user") => {
            if a.claude_peer_message(m) {
                return;
            }
            if vbool(m, "isMeta") || vbool(m, "isCompactSummary") {
                return;
            }
            let msg = vobj(m, "message");
            if let Some(t) = msg.get("content").and_then(Value::as_str) {
                let t = a.replay_widget_replies(t);
                if !t.is_empty() && !t.starts_with('<') {
                    a.add_entry(Entry { kind: EntryKind::User, text: t, ..Default::default() });
                }
                return;
            }
            if let Some(e) = replay_user(a, msg.get("content").unwrap_or(&NULL)) {
                a.add_entry(e);
                return;
            }
            apply(a, false, m);
        }
        Some("attachment") => {
            let att = vobj(m, "attachment");
            if is(att, "type", "queued_command") && a.claude_peer_message(att) {
                return;
            }
            if !is(att, "type", "queued_command") || !is(att, "commandMode", "prompt") {
                return;
            }
            if let Some(t) = att.get("prompt").and_then(Value::as_str) {
                let t = a.replay_widget_replies(t);
                if !t.is_empty() && !t.starts_with('<') {
                    a.add_entry(Entry { kind: EntryKind::User, text: t, ..Default::default() });
                }
            } else if let Some(e) = replay_user(a, att.get("prompt").unwrap_or(&NULL)) {
                a.add_entry(e);
            }
        }
        _ => {}
    }
}
