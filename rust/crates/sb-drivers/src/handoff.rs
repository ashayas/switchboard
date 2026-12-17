//! Port of handoff.go: handing a session's work to a new session.

use crate::shim::{Entry, EntryKind, State};
use crate::util::{clip_runes, one_line};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::fmt::Write;

/// handoff.go runAsMessage.
pub fn run_as_message(operator: &str, source: &str, text: &str) -> String {
    let tag = if source.is_empty() {
        format!("[run as {operator}]")
    } else {
        format!("[run as {operator}, hand off from {source}]")
    };
    format!("{tag} {text}").trim().to_string()
}

pub const HANDOFF_REPLY_BUDGET: usize = 20000;
pub const HANDOFF_TRIMMED: usize = 600;

/// reflect.go reflectLead.
pub const REFLECT_LEAD: &str = "[switchboard] This session is ending.";

static REPLY_FAILED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^\s*(api error|claude ai usage limit reached|credit balance is too low)").unwrap());

/// limit.go limitHit.
static LIMIT_HIT: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)you['’]ve hit your [^·\n]*limit").unwrap());

/// handoff.go failedReply.
pub fn failed_reply(text: &str) -> bool {
    LIMIT_HIT.is_match(text) || REPLY_FAILED.is_match(text)
}

/// handoff.go stillWorking.
pub fn still_working(st: State) -> bool {
    !matches!(st, State::Ended | State::Done | State::Failed | State::Interrupted)
}

/// What handoffBrief reads from the source session's Snapshot.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub id: String,
    pub title: String,
    pub goal: String,
    pub cwd: String,
    pub host: String,
    pub brief: String,
    pub work_branch: String,
    /// Snapshot.Branch.
    pub branch: String,
    pub state: State,
    pub entries: Vec<Entry>,
    pub cloud: bool,
    /// The source runs the claude driver (its transcript file is useful).
    pub claude: bool,
}

impl Source {
    fn branch_or_work(&self) -> &str {
        if self.branch.is_empty() {
            &self.work_branch
        } else {
            &self.branch
        }
    }
}

/// work.go fileWork, the parts the brief prints.
#[derive(Clone, Debug, Default)]
pub struct FileWork {
    pub path: String,
    pub status: String,
}

/// work.go sessionWork, the parts the brief prints.
#[derive(Clone, Debug, Default)]
pub struct Work {
    pub files: Vec<FileWork>,
    pub merged: bool,
    pub left: String,
    pub conflicts: Vec<String>,
    pub err: String,
}

/// handoff.go (*mcpServer).handOff: fills in the start_session args for a
/// hand-off and returns the args' prompt. `transcript` is the claude
/// transcript file when the source is a local-or-host claude session.
pub fn hand_off(s: &Source, args: &mut Map<String, Value>, host_label: &str, work: &Work, transcript: &str) {
    let str = |args: &Map<String, Value>, k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let mut same_folder = str(args, "folder").is_empty();
    if same_folder {
        args.insert("folder".into(), json!(s.cwd));
        if str(args, "host").is_empty() {
            let h = if s.host.is_empty() { host_label } else { &s.host };
            args.insert("host".into(), json!(h));
        }
    } else {
        same_folder = clean(&str(args, "folder")) == clean(&s.cwd);
    }
    let working = still_working(s.state);
    let branch = s.branch_or_work().to_string();
    let mut split = false;
    if same_folder && !args.contains_key("worktree") && !s.cloud {
        if !working {
            args.insert("worktree".into(), json!(false));
        } else if !branch.is_empty() {
            args.insert("worktree".into(), json!(true));
            if str(args, "base").is_empty() {
                args.insert("base".into(), json!(branch));
            }
            split = str(args, "base") == branch;
        }
    }
    let transcript = if s.claude && !s.cloud { transcript } else { "" };
    let prompt = handoff_brief(s, work, &str(args, "prompt"), split, transcript);
    args.insert("prompt".into(), json!(prompt));
}

/// Builds a hand-off [`Source`] from a live [`sb_core::Snapshot`].
pub fn source_from_snapshot(s: &sb_core::Snapshot, claude: bool) -> Source {
    Source {
        id: s.meta.id.clone(),
        title: s.meta.title.clone(),
        goal: s.meta.goal.clone(),
        cwd: s.meta.cwd.clone(),
        host: s.meta.host.clone(),
        brief: s.meta.brief.clone(),
        work_branch: s.meta.work_branch.clone(),
        branch: s.branch.clone(),
        state: s.state,
        entries: s.entries.clone(),
        cloud: s.meta.cloud.is_some(),
        claude,
    }
}

/// Go `(*mcpServer).handOff(src, args)` over a live `Arc<Agent>` and `Arc<Hub>`.
pub fn hand_off_agent(
    hub: &std::sync::Arc<sb_core::Hub>,
    src: &std::sync::Arc<sb_core::Agent>,
    args: &mut Map<String, Value>,
    work: &Work,
) {
    let snap = src.snapshot();
    let is_claude = crate::driver::is_claude_driver(src);
    let source = source_from_snapshot(&snap, is_claude);
    let transcript = if is_claude && snap.meta.cloud.is_none() && snap.meta.host.is_empty() {
        crate::driver::claude_transcript_file_local(Some(hub), &snap.meta)
    } else {
        String::new()
    };
    let host_label = hub.hosts().host_label("");
    hand_off(&source, args, &host_label, work, &transcript);
}

/// filepath.Clean for comparing folders.
fn clean(p: &str) -> String {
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
    if abs {
        format!("/{s}")
    } else if s.is_empty() {
        ".".into()
    } else {
        s
    }
}

/// attach.go userLine: a user entry's text with its image count.
pub fn user_line(e: &Entry) -> String {
    match e.images.len() {
        1 => format!("{} [1 image]", e.text).trim().to_string(),
        n if n > 1 => format!("{} [{n} images]", e.text).trim().to_string(),
        _ => e.text.clone(),
    }
}

/// handoff.go openingPrompt.
pub fn opening_prompt(s: &Source) -> String {
    s.entries.iter().find(|e| e.kind == EntryKind::User).map(user_line).unwrap_or_else(|| s.brief.clone())
}

/// handoff.go handoffBrief.
pub fn handoff_brief(s: &Source, w: &Work, instruction: &str, split: bool, transcript: &str) -> String {
    let mut b = String::new();
    let _ = write!(
        b,
        "You are taking over work from another Switchboard session, {} ({}). That session is left as it is, so do not expect it to change or answer.\n",
        go_quote(&s.title),
        s.id
    );
    let line = |b: &mut String, k: &str, v: &str| {
        if !v.is_empty() {
            let _ = write!(b, "\n{k}: {v}");
        }
    };
    line(&mut b, "Goal", &s.goal);
    let mut folder = s.cwd.clone();
    if !s.host.is_empty() {
        folder += &format!(" on {}", s.host);
    }
    line(&mut b, "Folder", &folder);
    line(&mut b, "Branch", s.branch_or_work());
    if split {
        let _ = write!(b, "\nIt was still working when this was handed off, so you have your own worktree branched from {}. Its uncommitted changes and anything it does from now on are not in your copy.", s.branch_or_work());
    }
    let block = |b: &mut String, k: &str, v: &str| {
        let v = v.trim();
        if !v.is_empty() {
            let _ = write!(b, "\n\n{k}:\n{v}");
        }
    };
    let mut turns = handoff_turns(s);
    let trimmed = trim_replies(&mut turns);
    let n = turns.len();
    for (i, t) in turns.iter().enumerate() {
        let last = i == n - 1;
        let label = match (i == 0, last) {
            (true, true) => "Its first prompt, which is also its last user message",
            (true, false) => "Its first prompt",
            (false, true) => "Its last user message",
            _ => "Then the user wrote",
        };
        block(&mut b, label, &t.user);
        block(&mut b, "Its reply", &t.reply);
        if last {
            b.push_str("\n\n");
            b.push_str(&last_turn_status(t, still_working(s.state)));
        }
    }
    if trimmed {
        b.push_str("\n\nOlder replies are shortened, ending in [shortened].");
    }
    if !transcript.is_empty() {
        let _ = write!(b, "\n\nIts full transcript, with every tool call and result, is {transcript}. Read it for anything this brief leaves out.");
    }
    if !w.err.is_empty() {
        let _ = write!(b, "\n\nWhat it changed is unknown: {}", w.err);
    } else if w.files.is_empty() {
        b.push_str("\n\nIt edited no files.");
    } else {
        b.push_str("\n\nWhat it changed:");
        for f in &w.files {
            let _ = write!(b, "\n- {} {}", f.status, f.path);
        }
    }
    if w.merged && !w.files.is_empty() {
        b.push_str("\nIts branch is merged.");
    }
    if !w.left.is_empty() {
        let _ = write!(b, "\nLeft in its worktree: {}", w.left);
    }
    if !w.conflicts.is_empty() {
        let _ = write!(b, "\nOther sessions also touched: {}", w.conflicts.join(", "));
    }
    let instruction = if instruction.is_empty() { "Carry on from where it stopped." } else { instruction };
    block(&mut b, "The user's instruction", &clip_runes(instruction, 4000));
    b
}

/// Go's %q for a string (strconv.Quote), close enough for titles.
fn go_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// handoff.go handoffTurn.
#[derive(Clone, Debug, Default)]
pub struct Turn {
    pub user: String,
    pub reply: String,
    pub err: String,
    pub replies: Vec<String>,
}

/// handoff.go handoffTurns.
pub fn handoff_turns(s: &Source) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    let mut skip = false;
    let mut have = false;
    for e in &s.entries {
        if e.kind == EntryKind::User {
            skip = e.text.starts_with(REFLECT_LEAD);
            if !skip {
                turns.push(Turn { user: user_line(e), ..Default::default() });
                have = true;
            }
            continue;
        }
        if skip || e.kind != EntryKind::Assistant && e.kind != EntryKind::Error {
            continue;
        }
        if !have {
            turns.push(Turn { user: s.brief.clone(), ..Default::default() });
            have = true;
        }
        let t = turns.last_mut().expect("have");
        let text = e.text.trim();
        if text.is_empty() {
        } else if e.kind == EntryKind::Error || failed_reply(text) {
            t.err = text.into();
        } else {
            t.replies.push(text.into());
            t.err.clear();
        }
    }
    if turns.is_empty() && !s.brief.trim().is_empty() {
        turns.push(Turn { user: s.brief.clone(), ..Default::default() });
    }
    turns
}

/// handoff.go trimReplies: keeps the newest replies whole within the
/// budget and shortens older ones. Says whether it shortened any.
pub fn trim_replies(turns: &mut [Turn]) -> bool {
    let (mut left, mut trimmed) = (HANDOFF_REPLY_BUDGET, false);
    let last = turns.len().saturating_sub(1);
    for i in (0..turns.len()).rev() {
        let t = &mut turns[i];
        t.reply = t.replies.join("\n\n");
        let n = t.reply.chars().count();
        if n <= left {
            left -= n;
        } else if i == last {
            t.reply = clip_runes(&t.reply, left) + " [shortened]";
            left = 0;
            trimmed = true;
        } else {
            left = 0;
            if n > HANDOFF_TRIMMED {
                t.reply = t.reply.chars().take(HANDOFF_TRIMMED).collect::<String>() + "... [shortened]";
                trimmed = true;
            }
        }
    }
    trimmed
}

/// handoff.go lastTurnStatus.
pub fn last_turn_status(t: &Turn, working: bool) -> String {
    if !t.err.is_empty() {
        return format!(
            "It stopped on an error before finishing its answer to that message: {}",
            clip_runes(&one_line(&t.err), 300)
        );
    }
    match (working, t.reply.is_empty()) {
        (true, true) => "It had not answered that message yet and was still working on it when this was handed off.",
        (true, false) => "It was still working on that message when this was handed off, so its reply may be incomplete.",
        (false, true) => "It did not answer that message.",
        (false, false) => "It answered it.",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(kind: EntryKind, text: &str) -> Entry {
        Entry { kind, text: text.into(), ..Default::default() }
    }

    #[test]
    fn handoff_brief_test() {
        let s = Source {
            branch: "switchboard/towel-1a2b".into(),
            entries: vec![
                e(EntryKind::User, "Find a towel for Arthur"),
                e(EntryKind::Assistant, "Looking"),
                e(EntryKind::User, "Hurry, the Vogons"),
                e(EntryKind::Assistant, "Packed the beach towel"),
            ],
            id: "1a2b3c4d".into(),
            title: "Towel".into(),
            goal: "Leave Earth".into(),
            cwd: "/src/guide".into(),
            ..Default::default()
        };
        let w = Work { files: vec![FileWork { path: "bag.txt".into(), status: "uncommitted".into() }], ..Default::default() };
        let got = handoff_brief(&s, &w, "Add a toothbrush", true, "");
        for want in [
            r#""Towel" (1a2b3c4d)"#, "Goal: Leave Earth", "Folder: /src/guide", "Branch: switchboard/towel-1a2b",
            "branched from switchboard/towel-1a2b", "Its first prompt:\nFind a towel for Arthur", "Its reply:\nPacked the beach towel",
            "It answered it.", "- uncommitted bag.txt", "The user's instruction:\nAdd a toothbrush",
        ] {
            assert!(got.contains(want), "brief lacks {want:?}:\n{got}");
        }
        let got = handoff_brief(&s, &Work::default(), "", false, "");
        assert!(!got.contains("branched from") && got.contains("edited no files") && got.contains("Carry on"), "idle brief:\n{got}");
    }

    #[test]
    fn handoff_brief_after_limit_test() {
        let limit = "You've hit your org's monthly spend limit · resets Jan 1, 12am (UTC)";
        let users = [
            "Design a pager rota for the platform team",
            "Turn the design into a one-page doc",
            "Move the escalation table to the top",
            "Add who covers public holidays",
            "Shorten the intro",
            "Looks good, ship the doc",
            "Does PagerDuty support follow-the-sun overrides?",
        ];
        let mut es = Vec::new();
        for (i, u) in users[..6].iter().enumerate() {
            es.push(e(EntryKind::User, u));
            es.push(Entry { kind: EntryKind::Tool, tool: "Read".into(), text: "notes.md".into(), ..Default::default() });
            es.push(e(EntryKind::Assistant, &format!("Reply {} done.", i + 1)));
        }
        es.extend([
            e(EntryKind::User, users[6]),
            e(EntryKind::Assistant, "Checking the PagerDuty docs."),
            e(EntryKind::Assistant, limit),
            e(EntryKind::Error, limit),
        ]);
        let mut s = Source { state: State::Done, entries: es, id: "8b9a30c5".into(), title: "Rota".into(), cwd: "/src/rota".into(), ..Default::default() };
        let file = "/home/u/.claude/projects/-src-rota/8b9a30c5.jsonl";
        let got = handoff_brief(&s, &Work::default(), "", false, file);
        let mut wants: Vec<String> = users[1..6].iter().map(|s| s.to_string()).collect();
        wants.extend(
            [
                format!("Its first prompt:\n{}", users[0]),
                "Reply 1 done.".into(),
                "Reply 2 done.".into(),
                "Reply 6 done.".into(),
                format!("Its last user message:\n{}", users[6]),
                "Checking the PagerDuty docs.".into(),
                "stopped on an error before finishing".into(),
                file.into(),
            ],
        );
        for want in &wants {
            assert!(got.contains(want.as_str()), "brief lacks {want:?}:\n{got}");
        }
        assert_eq!(got.matches("spend limit").count(), 1, "limit error shown once:\n{got}");

        let long = "word ".repeat(1000);
        s.entries = (0..12)
            .flat_map(|i| [e(EntryKind::User, &format!("Question {i}")), e(EntryKind::Assistant, &format!("Answer {i} {long} end {i}"))])
            .collect();
        let got = handoff_brief(&s, &Work::default(), "", false, file);
        for i in 0..12 {
            assert!(got.contains(&format!("Question {i}\n")), "brief lacks question {i}");
        }
        assert!(got.contains("end 11") && got.contains("end 10") && !got.contains("end 0") && got.contains("Answer 0 word"));
        assert!(got.chars().count() <= 2 * HANDOFF_REPLY_BUDGET && got.contains(file) && got.contains("It answered it."));
    }

    /// The args half of TestHandoffFolder.
    #[test]
    fn handoff_folder_test() {
        let mut s = Source { cwd: "/src/towel".into(), state: State::Done, claude: true, ..Default::default() };
        let mut args = Map::new();
        args.insert("prompt".into(), json!("Add a toothbrush"));
        hand_off(&s, &mut args, "This Mac", &Work::default(), "");
        assert_eq!(args["folder"], "/src/towel");
        assert_eq!(args["host"], "This Mac");
        assert_eq!(args["worktree"], false);
        assert!(args.get("base").is_none());

        s.state = State::Working;
        s.branch = "switchboard/towel".into();
        let mut args = Map::new();
        args.insert("prompt".into(), json!("Add a toothbrush"));
        hand_off(&s, &mut args, "This Mac", &Work::default(), "/t.jsonl");
        assert_eq!(args["worktree"], true);
        assert_eq!(args["base"], "switchboard/towel");
        assert!(args["prompt"].as_str().unwrap().contains("branched from switchboard/towel"));
        assert!(args["prompt"].as_str().unwrap().contains("/t.jsonl"));

        let mut args = Map::new();
        args.insert("prompt".into(), json!("x"));
        args.insert("folder".into(), json!("/elsewhere"));
        hand_off(&s, &mut args, "This Mac", &Work::default(), "");
        assert!(!args.contains_key("worktree"));
    }

    #[test]
    fn small_helpers() {
        assert_eq!(run_as_message("Zaphod", "", "go"), "[run as Zaphod] go");
        assert_eq!(run_as_message("Zaphod", "Towel", ""), "[run as Zaphod, hand off from Towel]");
        assert!(failed_reply("API Error: 500"));
        assert!(failed_reply("You’ve hit your limit · resets 3pm"));
        assert!(!failed_reply("fine"));
        assert_eq!(go_quote("a\"b\n"), r#""a\"b\n""#);
        assert_eq!(clean("/a/./b/../c/"), "/a/c");
        let s = Source { brief: "do it".into(), ..Default::default() };
        assert_eq!(opening_prompt(&s), "do it");
        assert_eq!(handoff_turns(&s).len(), 1);
    }
}
