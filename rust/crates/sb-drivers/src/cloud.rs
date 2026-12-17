//! Port of cloud.go and cloud_claude.go: handing work off to Claude Code
//! on the web or Codex cloud, and reading cloud sessions back.

pub use crate::cloud_hub::*;

use crate::claude::{claude_questions, claude_summary, line_time, replay_line};
use crate::session::Session;
use crate::shim::{CloudRef, CloudSettings, CloudTool, Entry, EntryKind, Pending, State};
use crate::util::*;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::process::Command;
use std::time::Duration;

pub const CLOUD_HOST: &str = "cloud";
pub const DEFAULT_CLOUD_CAP: i64 = 3;
pub const CLOUD_ACTIVE_EVERY: Duration = Duration::from_secs(15);
pub const CLOUD_IDLE_EVERY: Duration = Duration::from_secs(120);
/// cloud.go tipUnknown: a follow-up's branch tip could not be read.
pub const TIP_UNKNOWN: &str = "?";
/// cloud.go notListed.
pub const NOT_LISTED: &str = "not listed";

pub static CLOUD_SESSION_URL: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"https://claude\.ai/code/(session_[A-Za-z0-9]+)").unwrap());

pub static TERMINAL_CODES: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)").unwrap());

/// Strips terminal escape codes from PTY output.
pub fn strip_terminal(s: &str) -> String {
    TERMINAL_CODES.replace_all(s, "").into_owned()
}

/// The session id in `claude --cloud` output, once it prints the URL.
pub fn cloud_session_id(text: &str) -> Option<String> {
    CLOUD_SESSION_URL.captures(text).map(|c| c[1].to_string())
}

/// argv for `claude --ref <ref> --cloud <text>` (run on a PTY).
pub fn claude_cloud_argv(bin: &str, start_ref: &str, text: &str) -> Vec<String> {
    vec![bin.into(), "--ref".into(), start_ref.into(), "--cloud".into(), text.into()]
}

/// cloud.go refRefusal: why `claude --cloud --ref` refused, without the
/// CLI's own advice to drop --ref.
pub fn ref_refusal(text: &str) -> Option<String> {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let at = flat.find("can't be used:")?;
    let end = flat[at..].find("--ref to ")?;
    let why = flat[at + "can't be used:".len()..at + end].trim();
    let why = why.strip_suffix("drop").unwrap_or(why).trim();
    let why = why.strip_suffix("or").unwrap_or(why);
    let why = why.trim_end_matches([' ', ',', '\u{2014}']);
    Some(redact(&format!("{why}.")))
}

/// cloud.go lastLine: the last 30 words of output, redacted.
pub fn last_line(s: &str) -> String {
    let s = s.trim().replace('\r', "\n");
    let words: Vec<&str> = s.split_whitespace().collect();
    if words.is_empty() {
        return "it printed nothing".into();
    }
    redact(&words[words.len().saturating_sub(30)..].join(" "))
}

/// cloud.go handOffText.
pub fn hand_off_text(prompt: &str, branch: &str) -> String {
    format!("{prompt}\n\nPush your work to the branch {branch}.")
}

/// cloud.go cloudName.
pub fn cloud_name(kind: &str) -> &'static str {
    if kind == "codex" {
        "Codex cloud"
    } else {
        "Claude Code on the web"
    }
}

/// cloud.go teleportCommand. `quoted_cwd` is host.Quote(m.Cwd).
pub fn teleport_command(quoted_cwd: &str, id: &str) -> String {
    format!("cd {quoted_cwd} && claude --teleport {id}")
}

/// argv to send a follow-up (the text goes on stdin, never in argv).
pub fn cloud_send_argv(bin: &str, id: &str) -> Vec<String> {
    vec![bin.into(), "-p".into(), "--cloud".into(), id.into(), "--output-format".into(), "json".into()]
}

/// The JSON `claude -p --cloud` prints after a follow-up.
#[derive(Debug, Default, Deserialize)]
pub struct SendResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub error: String,
}

/// cloud.go cloudSend: the error for a failed follow-up, if any.
pub fn send_error(out: &[u8], run_err: Option<&str>) -> Option<String> {
    let r: SendResult = serde_json::from_slice(out).unwrap_or_default();
    if run_err.is_none() && r.ok {
        return None;
    }
    let why = if r.error.is_empty() { run_err.unwrap_or("").to_string() } else { r.error };
    Some(format!("the follow up did not reach the cloud session: {why}"))
}

pub const CODEX_FOLLOW_UP: &str = "Switchboard cannot send follow ups to Codex cloud; continue in the Codex app";

/// cloud.go codexTask: one row of `codex cloud list --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CodexTask {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: String,
}

pub fn codex_list_argv(bin: &str, env: &str) -> Vec<String> {
    [bin, "cloud", "list", "--json", "--env", env, "--limit", "20"].map(String::from).to_vec()
}

pub fn codex_exec_argv(bin: &str, env: &str, brief: &str) -> Vec<String> {
    [bin, "cloud", "exec", "--env", env, "--", brief].map(String::from).to_vec()
}

pub fn codex_apply_argv(bin: &str, id: &str) -> Vec<String> {
    [bin, "apply", id].map(String::from).to_vec()
}

/// Parses `codex cloud list --json`.
pub fn parse_codex_tasks(out: &[u8]) -> anyhow::Result<Vec<CodexTask>> {
    #[derive(Deserialize)]
    struct R {
        #[serde(default)]
        tasks: Option<Vec<CodexTask>>,
    }
    let r: R = serde_json::from_slice(out).map_err(|e| anyhow::anyhow!("codex cloud list: {e}"))?;
    Ok(r.tasks.unwrap_or_default())
}

/// cloud.go pickCodexTask: which new task is the one we just sent.
pub fn pick_codex_task(fresh: &[CodexTask], prompt: &str) -> anyhow::Result<CodexTask> {
    match fresh.len() {
        0 => anyhow::bail!("Codex accepted the task but it is not in codex cloud list yet; check the Codex app"),
        1 => return Ok(fresh[0].clone()),
        _ => {}
    }
    let first = prompt.split('\n').next().unwrap_or("").trim();
    let matched: Vec<&CodexTask> = fresh
        .iter()
        .filter(|t| {
            let title = t.title.trim();
            !title.is_empty() && (first.starts_with(title) || title.starts_with(first))
        })
        .collect();
    if matched.len() == 1 {
        return Ok(matched[0].clone());
    }
    anyhow::bail!("Codex has {} new tasks and Switchboard cannot tell which is this one; check the Codex app", fresh.len())
}

/// cloud.go checkCloud for codex: whether a task status means it ended.
pub fn codex_task_finished(status: &str) -> bool {
    let st = status.to_lowercase();
    !st.is_empty() && !["progress", "pending", "queued", "running"].iter().any(|w| st.contains(w))
}

/// The note checkCloud adds when a codex task ended.
pub fn codex_finished_what(found: &str) -> String {
    if found == NOT_LISTED {
        "is not in Codex's list of recent tasks; open it in Codex to see how it ended".into()
    } else {
        format!("finished with status {found}")
    }
}

/// cloud.go checkCloudRepo, given the repo's origin url and a remote-key
/// function (opmem.RemoteKey).
pub fn check_cloud_repo(
    kind: &str,
    top: &str,
    origin: Option<&str>,
    set: &CloudSettings,
    remote_key: &dyn Fn(&str) -> String,
    origin_without_secrets: &dyn Fn(&str) -> String,
) -> anyhow::Result<()> {
    let origin = origin.filter(|o| !o.is_empty()).ok_or_else(|| anyhow::anyhow!("{top} has no origin remote"))?;
    if kind != "codex" {
        return Ok(());
    }
    let what = "Codex environment";
    let ok = set.codex_repos.iter().any(|r| {
        let k = remote_key(r);
        !k.is_empty() && k == remote_key(origin)
    });
    if ok {
        return Ok(());
    }
    anyhow::bail!(
        "the {what} is not set up for {}; if it covers that repo, add its origin to the {what} repos in Settings > Hosts > Cloud",
        origin_without_secrets(origin)
    )
}

/// cloud.go cloudApprovalKey given the repo root (opsOn("").Root) and realPath.
pub fn cloud_approval_key(prov: &str, real_root: &str) -> String {
    format!("{prov}:{real_root}")
}

fn git(dir: &str, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    if !out.status.success() {
        anyhow::bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// cloud.go remoteTip: the tip of branch on origin, "" when it has none.
pub fn remote_tip(clone: &str, branch: &str) -> anyhow::Result<String> {
    let out = git(clone, &["ls-remote", "--heads", "origin", &format!("refs/heads/{branch}")])?;
    Ok(out.trim().split('\t').next().unwrap_or("").to_string())
}

/// cloud.go cloudStartRef: the current branch if origin has it, else
/// origin's default branch.
pub fn cloud_start_ref(top: &str) -> anyhow::Result<String> {
    if let Ok(branch) = git(top, &["symbolic-ref", "--short", "-q", "HEAD"]) {
        let branch = branch.trim();
        if !branch.is_empty() && remote_tip(top, branch).is_ok_and(|t| !t.is_empty()) {
            return Ok(branch.to_string());
        }
    }
    let out = git(top, &["ls-remote", "--symref", "origin", "HEAD"])
        .map_err(|e| anyhow::anyhow!("could not read the default branch of origin: {e}"))?;
    for l in out.split('\n') {
        if let Some(rest) = l.strip_prefix("ref: refs/heads/") {
            return Ok(rest.split('\t').next().unwrap_or("").to_string());
        }
    }
    anyhow::bail!("origin names no default branch, so the cloud session has no branch to start from")
}

// ---------------------------------------------------------------------------
// cloud_claude.go: reading Claude Code on the web sessions through a
// `claude -p` control channel.

/// argv of the control-channel claude process.
pub fn ctl_argv(bin: &str) -> Vec<String> {
    [bin, "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--strict-mcp-config"]
        .map(String::from)
        .to_vec()
}

pub fn session_request(id: &str) -> Value {
    json!({"subtype": "get_cloud_session", "session_id": id})
}

pub fn transcript_request(id: &str, cursor: &str) -> Value {
    let mut r = json!({"subtype": "get_cloud_session_transcript", "session_id": id, "limit": 1000});
    if !cursor.is_empty() {
        r["cursor"] = json!(cursor);
    }
    r
}

/// The request id of a control_response line, if it is one.
pub fn control_response_id(line: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(line).ok()?;
    if !is(&v, "type", "control_response") {
        return None;
    }
    Some(vstr(vobj(&v, "response"), "request_id").to_string())
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct CloudSummary {
    #[serde(default)]
    pub status_detail: String,
    #[serde(default)]
    pub needs_action: String,
}

/// cloud_claude.go cloudSession.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct CloudSession {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_event_at: String,
    #[serde(default)]
    pub summary: CloudSummary,
}

/// cloud_claude.go cloudPrompt: a tool call waiting for the user.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct CloudPrompt {
    #[serde(default)]
    pub tool_use_id: String,
    #[serde(default)]
    pub tool_name: String,
}

/// cloud_claude.go cloudAnswer.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct CloudAnswer {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub session: Option<CloudSession>,
    #[serde(default, rename = "waiting_connectors", deserialize_with = "null_vec")]
    pub waiting: Vec<CloudPrompt>,
    #[serde(default, deserialize_with = "null_vec")]
    pub entries: Vec<Value>,
    #[serde(default)]
    pub next_cursor: String,
}

fn null_vec<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

/// cloud_claude.go parseCloudAnswer.
pub fn parse_cloud_answer(line: &[u8]) -> anyhow::Result<CloudAnswer> {
    #[derive(Deserialize, Default)]
    struct Inner {
        #[serde(default)]
        subtype: String,
        #[serde(default)]
        error: String,
        #[serde(default)]
        response: CloudAnswer,
    }
    #[derive(Deserialize)]
    struct Outer {
        #[serde(default)]
        response: Inner,
    }
    let m: Outer = serde_json::from_slice(line)
        .map_err(|e| anyhow::anyhow!("claude answered something Switchboard cannot read: {e}"))?;
    let r = m.response;
    if r.subtype != "success" {
        anyhow::bail!("{}", redact(first_non_empty(&[&r.error, "claude refused the request"])));
    }
    if r.response.status != "ok" {
        let a = &r.response;
        anyhow::bail!("{}", redact(first_non_empty(&[&a.message, &a.reason, "claude did not read the cloud session"])));
    }
    Ok(r.response)
}

fn first_non_empty<'a>(v: &[&'a str]) -> &'a str {
    v.iter().copied().find(|s| !s.is_empty()).unwrap_or("")
}

/// The no-status error of cloud_claude.go session().
pub const NO_SESSION_STATUS: &str = "claude gave no status for the session; update Claude Code";

/// cloud_claude.go cloudRead: one reading of a cloud session.
#[derive(Clone, Debug, Default)]
pub struct CloudRead {
    pub session: Option<CloudSession>,
    pub waiting: Vec<CloudPrompt>,
    pub entries: Vec<Value>,
    /// The transcript was read (entries are the whole transcript).
    pub fresh: bool,
    pub err: Option<String>,
}


/// The per-agent cloud reading state (Agent.cloudOpen, cloudEcho,
/// cloudSeen, cloudAt in Go).
#[derive(Clone, Debug, Default)]
pub struct CloudTrack {
    pub open: Vec<CloudTool>,
    /// Follow-ups we sent, so their echo in the transcript is not shown twice.
    pub echo: Vec<String>,
    /// Transcript uuids already shown; None until the first reading.
    pub seen: Option<HashSet<String>>,
    /// The session's last_event_at at the last transcript read.
    pub at: String,
}

/// cloud_claude.go cloudEvent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudEvent {
    Quiet,
    Needs,
    Finished,
    Failed,
}

/// The agent state a cloud reading updates.
pub trait CloudAgent: Session {
    fn cloud(&mut self) -> &mut CloudRef;
    fn track(&mut self) -> &mut CloudTrack;
    fn set_pending(&mut self, p: Vec<Pending>);
    fn set_err(&mut self, err: &str);
    /// a.TurnFrom = now.
    fn turn_from_now(&mut self);
    /// Clears Entries, toolIdx and widgets before the first transcript.
    fn reset_entries(&mut self);
    fn title(&self) -> String;
}

/// cloud_claude.go applyClaudeCloud: applies a reading to the agent and
/// says what the hub should report.
pub fn apply_claude_cloud<A: CloudAgent + ?Sized>(a: &mut A, r: &CloudRead) -> CloudEvent {
    match &r.err {
        Some(e) => {
            a.cloud().unread = e.clone();
            eprintln!("cloud {}: {e}", a.title());
        }
        None => a.cloud().unread.clear(),
    }
    if r.fresh {
        replay_cloud(a, &r.entries);
        a.track().at = r.session.as_ref().map(|s| s.last_event_at.clone()).unwrap_or_default();
    }
    let Some(session) = &r.session else { return CloudEvent::Quiet };
    let was = a.cloud().status.clone();
    let st = if session.status.is_empty() { "idle".to_string() } else { session.status.clone() };
    a.cloud().status = st.clone();
    a.cloud().done = st == "idle" || st == "failed" || st == "archived";
    let working = a.state() == State::Working;
    a.set_pending(Vec::new());
    match st.as_str() {
        "requires_action" => {
            let p = cloud_pending(a.track(), &r.waiting, &session.summary.needs_action);
            let act = if p.questions.is_empty() {
                format!("Wants to run {}", p.tool).trim().to_string()
            } else {
                "Has a question".into()
            };
            let req = p.req_id.clone();
            a.set_pending(vec![p]);
            a.set_state(State::NeedsYou);
            a.set_activity(&act);
            if a.cloud().asked == req {
                return CloudEvent::Quiet;
            }
            a.cloud().asked = req;
            CloudEvent::Needs
        }
        "running" | "pending" => {
            a.set_state(State::Working);
            if !working {
                a.turn_from_now();
            }
            if a.activity().is_empty() || !working && !r.fresh {
                a.set_activity("Thinking");
            }
            a.cloud().asked.clear();
            CloudEvent::Quiet
        }
        "failed" => {
            a.set_state(State::Failed);
            a.set_activity("");
            let d = &session.summary.status_detail;
            a.set_err(if d.is_empty() { "The cloud session failed." } else { d });
            if was == "failed" {
                CloudEvent::Quiet
            } else {
                CloudEvent::Failed
            }
        }
        "archived" => {
            a.set_state(State::Ended);
            a.set_activity("");
            CloudEvent::Quiet
        }
        _ => {
            a.set_state(State::Done);
            a.set_activity("");
            a.cloud().asked.clear();
            if was == "running" || was == "pending" || was == "requires_action" {
                CloudEvent::Finished
            } else {
                CloudEvent::Quiet
            }
        }
    }
}

/// cloud_claude.go restoreCloud: state after a restart, from the saved status.
pub fn restore_cloud(status: &str) -> (State, &'static str, &'static str) {
    match status {
        "running" | "pending" | "requires_action" => (State::Working, "Reading the cloud session", ""),
        "failed" => (State::Failed, "", "The cloud session failed."),
        "archived" => (State::Ended, "", ""),
        _ => (State::Done, "", ""),
    }
}

/// The handed-off note at the top of a cloud tile.
pub fn handed_off_note(kind: &str, url: &str) -> String {
    format!("Handed off to {}: {url}", cloud_name(kind))
}

/// cloud_claude.go replayCloud: shows transcript lines not seen before.
pub fn replay_cloud<A: CloudAgent + ?Sized>(a: &mut A, entries: &[Value]) {
    if a.track().seen.is_none() {
        a.reset_entries();
        let t = a.track();
        t.open.clear();
        t.echo.clear();
        t.seen = Some(HashSet::new());
        let (kind, url) = (a.cloud().kind.clone(), a.cloud().url.clone());
        a.add_entry(Entry { kind: EntryKind::Note, text: handed_off_note(&kind, &url), ..Default::default() });
    }
    a.set_replaying(true);
    for m in entries {
        let id = vstr(m, "uuid");
        if !id.is_empty() {
            let seen = a.track().seen.get_or_insert_with(HashSet::new);
            if !seen.insert(id.to_string()) {
                continue;
            }
        }
        if vbool(m, "isSidechain") {
            continue;
        }
        track_cloud_tools(a.track(), m);
        if cloud_echoed(a.track(), m) {
            continue;
        }
        let n = a.entries_len();
        replay_line(a, m);
        if let Some(at) = line_time(m) {
            a.stamp_entries_at(n, at);
        }
    }
    a.set_replaying(false);
}

/// cloud_claude.go trackCloudTools.
pub fn track_cloud_tools(t: &mut CloudTrack, m: &Value) {
    for blk in varr(vobj(m, "message"), "content") {
        match blk.get("type").and_then(Value::as_str) {
            Some("tool_use") => t.open.push(CloudTool {
                id: vstr(blk, "id").into(),
                name: vstr(blk, "name").into(),
                input: as_map(blk.get("input").unwrap_or(&NULL)),
            }),
            Some("tool_result") => {
                let id = vstr(blk, "tool_use_id");
                if let Some(i) = t.open.iter().position(|x| x.id == id) {
                    t.open.remove(i);
                }
            }
            _ => {}
        }
    }
}

/// cloud_claude.go cloudEchoed: the transcript's copy of our follow-up.
pub fn cloud_echoed(t: &mut CloudTrack, m: &Value) -> bool {
    if !is(m, "type", "user") || t.echo.is_empty() {
        return false;
    }
    let Some(text) = vobj(m, "message").get("content").and_then(Value::as_str) else { return false };
    if text.trim() != t.echo[0].trim() {
        return false;
    }
    t.echo.remove(0);
    true
}

/// cloud_claude.go cloudPending: the prompt for a session that needs the user.
pub fn cloud_pending(t: &CloudTrack, waiting: &[CloudPrompt], needs: &str) -> Pending {
    let mut tool = None;
    for o in &t.open {
        if waiting.iter().any(|w| w.tool_use_id == o.id) {
            tool = Some(o);
        }
    }
    let tool = tool.or(t.open.last());
    let Some(tool) = tool else {
        return Pending { req_id: format!("cloud:{needs}"), summary: one_line(needs), ..Default::default() };
    };
    Pending {
        req_id: format!("cloud:{}", tool.id),
        tool: tool.name.clone(),
        input: tool.input.clone(),
        summary: cloud_tool_summary(&tool.name, &Value::Object(tool.input.clone())),
        questions: if tool.name == "AskUserQuestion" { claude_questions(&Value::Object(tool.input.clone())) } else { Vec::new() },
        ..Default::default()
    }
}

/// cloud_claude.go cloudToolSummary.
pub fn cloud_tool_summary(name: &str, input: &Value) -> String {
    let s = claude_summary(name, input);
    let empty = input.as_object().map_or(true, |m| m.is_empty());
    if !s.is_empty() || empty {
        return s;
    }
    clip(&serde_json::to_string(input).unwrap_or_default(), 160)
}

#[cfg(test)]
#[path = "cloud_tests.rs"]
mod tests;

// ---------------------------------------------------------------------------
// cloud_claude.go claudeCtl: a `claude -p` process used only for control
// requests about cloud sessions.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};

/// The process calls ClaudeCtl needs; the subset of sb-core's `HostProc`.
pub trait CtlProc: Send + Sync {
    fn write(&self, line: &[u8]) -> anyhow::Result<()>;
    fn close_input(&self) -> anyhow::Result<()>;
    fn is_done(&self) -> bool;
    fn stderr(&self) -> String;
    fn kill(&self);
}

/// cloud_claude.go claudeCtl.
#[derive(Default)]
pub struct ClaudeCtl {
    p: OnceLock<Arc<dyn CtlProc>>,
    wait: Mutex<HashMap<String, Sender<Vec<u8>>>>,
}

/// How long ask waits for an answer.
pub const CTL_TIMEOUT: Duration = Duration::from_secs(60);

impl ClaudeCtl {
    pub fn new() -> Arc<ClaudeCtl> {
        Arc::new(ClaudeCtl::default())
    }

    /// Wires the started process in. Call once, before ask.
    pub fn attach(&self, p: Arc<dyn CtlProc>) {
        let _ = self.p.set(p);
    }

    /// The line callback for the process's stdout.
    pub fn line(&self, b: &[u8]) {
        let Some(id) = control_response_id(b) else { return };
        let ch = self.wait.lock().unwrap().remove(&id);
        if let Some(ch) = ch {
            let _ = ch.send(b.to_vec());
        }
    }

    /// Opens the channel: attaches `p` and sends initialize.
    pub fn open(self: &Arc<Self>, p: Arc<dyn CtlProc>) -> anyhow::Result<()> {
        self.attach(p);
        if let Err(e) = self.ask(json!({"subtype": "initialize"})) {
            self.close();
            return Err(e);
        }
        Ok(())
    }

    /// cloud_claude.go ask: one control request and its answer line.
    pub fn ask(&self, req: Value) -> anyhow::Result<Vec<u8>> {
        self.ask_within(req, CTL_TIMEOUT)
    }

    pub fn ask_within(&self, req: Value, timeout: Duration) -> anyhow::Result<Vec<u8>> {
        let p = self.p.get().ok_or_else(|| anyhow::anyhow!("claude is not running"))?;
        let id = new_id();
        let (tx, rx) = channel();
        self.wait.lock().unwrap().insert(id.clone(), tx);
        let mut line = serde_json::to_vec(&json!({"type": "control_request", "request_id": id, "request": req}))?;
        line.push(b'\n');
        p.write(&line)?;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(b) => return Ok(b),
                Err(_) if p.is_done() => {
                    // A last answer may race the exit.
                    if let Ok(b) = rx.try_recv() {
                        return Ok(b);
                    }
                    anyhow::bail!("claude exited without answering: {}", last_line(&p.stderr()));
                }
                Err(_) if std::time::Instant::now() >= deadline => {
                    self.wait.lock().unwrap().remove(&id);
                    anyhow::bail!("context deadline exceeded");
                }
                Err(_) => {}
            }
        }
    }

    pub fn close(&self) {
        if let Some(p) = self.p.get() {
            let _ = p.close_input();
            p.kill();
        }
    }

    /// cloud_claude.go session.
    pub fn session(&self, id: &str) -> anyhow::Result<CloudAnswer> {
        let b = self.ask(session_request(id))?;
        let r = parse_cloud_answer(&b)?;
        if r.session.is_none() {
            anyhow::bail!(NO_SESSION_STATUS);
        }
        Ok(r)
    }

    /// cloud_claude.go transcript: every page of the transcript.
    pub fn transcript(&self, id: &str) -> anyhow::Result<Vec<Value>> {
        let mut all = Vec::new();
        let mut cursor = String::new();
        loop {
            let b = self.ask(transcript_request(id, &cursor))?;
            let r = parse_cloud_answer(&b)?;
            all.extend(r.entries);
            if r.next_cursor.is_empty() || r.next_cursor == cursor {
                return Ok(all);
            }
            cursor = r.next_cursor;
        }
    }

    /// cloud_claude.go readClaudeClouds, for one session: its status, and
    /// its transcript when the session moved since `seen_at`.
    pub fn read(&self, id: &str, seen_at: &str) -> CloudRead {
        let s = match self.session(id) {
            Ok(s) => s,
            Err(e) => return CloudRead { err: Some(e.to_string()), ..Default::default() },
        };
        let session = s.session.expect("checked in session()");
        let mut r = CloudRead { waiting: s.waiting, ..Default::default() };
        if session.last_event_at.is_empty() || session.last_event_at != seen_at {
            match self.transcript(id) {
                Ok(e) => {
                    r.entries = e;
                    r.fresh = true;
                }
                Err(e) => r.err = Some(e.to_string()),
            }
        }
        r.session = Some(session);
        r
    }
}

/// A local child process as a CtlProc (until the hub's local host is wired).
pub struct LocalCtlProc {
    child: Mutex<std::process::Child>,
    stdin: Mutex<Option<std::process::ChildStdin>>,
    stderr: Arc<Mutex<String>>,
    done: Arc<std::sync::atomic::AtomicBool>,
}

impl LocalCtlProc {
    /// Starts argv with env added, feeding stdout lines to `line`.
    pub fn start(argv: &[String], env: &[String], line: impl Fn(&[u8]) + Send + 'static) -> anyhow::Result<Arc<LocalCtlProc>> {
        use std::io::{BufRead, Read};
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        for kv in env {
            if let Some((k, v)) = kv.split_once('=') {
                cmd.env(k, v);
            }
        }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take();
        let out = child.stdout.take().expect("piped");
        let mut err = child.stderr.take().expect("piped");
        let stderr = Arc::new(Mutex::new(String::new()));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let se = stderr.clone();
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            se.lock().unwrap().push_str(&s);
        });
        let d = done.clone();
        std::thread::spawn(move || {
            let mut r = std::io::BufReader::new(out);
            let mut buf = Vec::new();
            while r.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                let l = buf.strip_suffix(b"\n").unwrap_or(&buf);
                line(l);
                buf.clear();
            }
            d.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        Ok(Arc::new(LocalCtlProc { child: Mutex::new(child), stdin: Mutex::new(stdin), stderr, done }))
    }
}

impl CtlProc for LocalCtlProc {
    fn write(&self, line: &[u8]) -> anyhow::Result<()> {
        use std::io::Write;
        match self.stdin.lock().unwrap().as_mut() {
            Some(w) => Ok(w.write_all(line)?),
            None => anyhow::bail!("the process exited"),
        }
    }
    fn close_input(&self) -> anyhow::Result<()> {
        self.stdin.lock().unwrap().take();
        Ok(())
    }
    fn is_done(&self) -> bool {
        self.done.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn stderr(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }
    fn kill(&self) {
        let mut c = self.child.lock().unwrap();
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// cloud_claude.go openClaudeCtl with a local process.
pub fn open_local_ctl(bin: &str, env: &[String]) -> anyhow::Result<Arc<ClaudeCtl>> {
    let c = ClaudeCtl::new();
    let c2 = Arc::downgrade(&c);
    let p = LocalCtlProc::start(&ctl_argv(bin), env, move |b| {
        if let Some(c) = c2.upgrade() {
            c.line(b);
        }
    })?;
    c.open(p)?;
    Ok(c)
}

// ---------------------------------------------------------------------------
// cloud.go claudeCloud: `claude --ref <ref> --cloud <text>` on a terminal,
// reading the new session's id from what it prints.

/// cloud.go claudeCloud. Gives up (killing claude) after `timeout`.
pub fn claude_cloud(bin: &str, dir: &str, env: &[String], start_ref: &str, text: &str, timeout: Duration) -> anyhow::Result<String> {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut full: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    full.push("TERM=xterm-256color".into());
    full.extend(env.iter().cloned());
    let argv = claude_cloud_argv(bin, start_ref, text);
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let term = sb_sys::start_terminal(&argv, dir, &full).map_err(|e| anyhow::anyhow!("claude --cloud: {e}"))?;
    let sb_sys::Terminal { file, child } = term;
    let mut reader = file.try_clone()?;
    let writer = Arc::new(Mutex::new(file));
    let child = Arc::new(Mutex::new(child));
    let found = Arc::new(AtomicBool::new(false));
    let exited = Arc::new(AtomicBool::new(false));
    {
        let (child, found, exited) = (child.clone(), found.clone(), exited.clone());
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + timeout;
            while !exited.load(Ordering::SeqCst) && !found.load(Ordering::SeqCst) {
                if std::time::Instant::now() >= deadline {
                    let _ = child.lock().unwrap().kill();
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }
    let kill = |child: &Arc<Mutex<std::process::Child>>| {
        let mut c = child.lock().unwrap();
        let _ = c.kill();
        let _ = c.wait();
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let r = reader.read(&mut buf);
        let n = *r.as_ref().unwrap_or(&0);
        out.extend_from_slice(&buf[..n]);
        let text = strip_terminal(&String::from_utf8_lossy(&out));
        if let Some(id) = cloud_session_id(&text) {
            found.store(true, Ordering::SeqCst);
            let _ = writer.lock().unwrap().write_all(&[4]);
            // Let claude finish on its own; kill it if it lingers.
            std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                loop {
                    if let Ok(Some(_)) = child.lock().unwrap().try_wait() {
                        break;
                    }
                    if std::time::Instant::now() >= deadline {
                        kill(&child);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                exited.store(true, Ordering::SeqCst);
                drop(writer);
            });
            return Ok(id);
        }
        if let Some(why) = ref_refusal(&text) {
            kill(&child);
            exited.store(true, Ordering::SeqCst);
            anyhow::bail!("Claude Code on the web did not start the session: {why}");
        }
        if r.is_err() || n == 0 {
            let _ = child.lock().unwrap().wait();
            exited.store(true, Ordering::SeqCst);
            anyhow::bail!("claude --cloud did not report a session: {}", last_line(&text));
        }
    }
}
