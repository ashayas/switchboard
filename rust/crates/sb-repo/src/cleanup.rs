//! Wall cleanup planning and session keep-reason checks (port of `cleanup.go` logic).
use crate::finish::forge_cli;
use crate::{plural, Direct, FileWork, Runner, Worktree};
use anyhow::{bail, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub fn and_list(xs: &[String]) -> String {
    match xs.len() {
        0 => String::new(),
        1 => xs[0].clone(),
        _ => format!(
            "{} and {}",
            xs[..xs.len() - 1].join(", "),
            xs.last().unwrap()
        ),
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct CleanSession {
    pub id: String,
    pub title: String,
    pub goal: String,
    pub finished: bool,
    pub keep: Vec<String>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct CleanRow {
    pub goal: String,
    pub sessions: Vec<CleanSession>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct CleanPlan {
    pub archive: bool,
    pub rows: Vec<CleanRow>,
}

impl CleanRow {
    pub fn title(&self) -> &str {
        if self.goal.is_empty() {
            &self.sessions[0].title
        } else {
            &self.goal
        }
    }

    pub fn reasons(&self) -> Vec<String> {
        self.sessions
            .iter()
            .flat_map(|s| {
                s.keep.iter().map(|k| {
                    if self.goal.is_empty() {
                        k.clone()
                    } else {
                        format!("{}: {k}", s.title)
                    }
                })
            })
            .collect()
    }

    pub fn clear(&self) -> bool {
        self.reasons().is_empty()
    }
}

pub fn sort_rows(rows: &mut [CleanRow]) {
    rows.sort_by(|a, b| b.clear().cmp(&a.clear()).then(a.title().cmp(b.title())));
}

pub fn plan_cleanup(list: &[CleanSession]) -> Vec<CleanRow> {
    let mut rows = vec![];
    let mut goals: BTreeMap<String, Vec<CleanSession>> = BTreeMap::new();
    for s in list {
        if !s.goal.is_empty() {
            goals.entry(s.goal.clone()).or_default().push(s.clone())
        } else if s.finished {
            rows.push(CleanRow {
                sessions: vec![s.clone()],
                ..Default::default()
            })
        }
    }
    for (goal, sessions) in goals {
        if sessions.iter().all(|s| s.finished) {
            rows.push(CleanRow { goal, sessions })
        }
    }
    sort_rows(&mut rows);
    rows
}

#[derive(Default, Clone, Debug)]
pub struct CleanFacts {
    pub open: String,
    pub open_pr: String,
    pub pushed_no_pr: String,
    pub asks: bool,
    pub servers: Vec<(String, u16)>,
    pub unchecked: Vec<String>,
}

pub fn keep_reasons(f: &CleanFacts) -> Vec<String> {
    let mut out = vec![];
    if !f.open.is_empty() {
        out.push(f.open.clone())
    }
    if !f.open_pr.is_empty() {
        out.push(format!("open PR {}", f.open_pr))
    }
    if !f.pushed_no_pr.is_empty() {
        out.push(format!("{} is pushed with no PR", f.pushed_no_pr))
    }
    if f.asks {
        out.push("its last reply asks you something".into())
    }
    for (n, p) in &f.servers {
        out.push(format!("{n} is serving on port {p}"))
    }
    if !f.unchecked.is_empty() {
        out.push(format!("could not check {}", and_list(&f.unchecked)))
    }
    out
}

pub fn reply_asks(text: &str) -> bool {
    let lower = text.to_lowercase();
    for p in [
        "open question",
        "questions for you",
        "question for you",
        "decisions for you",
        "decision for you",
        "decisions needed",
        "decision needed",
        "decisions to make",
        "needs a decision",
        "need a decision",
        "for you to decide",
        "need your",
        "needs your",
        "your call",
        "let me know",
        "want me to",
        "would you like",
        "do you want",
        "should i ",
        "please confirm",
        "before i proceed",
        "waiting on you",
        "awaiting your",
    ] {
        if lower.contains(p) {
            return true;
        }
    }
    let mut fence = false;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        if l.trim_end_matches(['*', '_', ')', '"', ' ']).ends_with('?') {
            return true;
        }
        let l = l.to_lowercase();
        let heading = if l.starts_with('#') {
            l.trim_start_matches('#').trim_start()
        } else if l.starts_with("**") {
            l.trim_start_matches("**").trim_start()
        } else if l.starts_with("__") {
            l.trim_start_matches("__").trim_start()
        } else {
            continue;
        };
        let heading = heading.strip_prefix("open ").unwrap_or(heading);
        for w in ["decision", "decisions", "question", "questions"] {
            if heading.strip_prefix(w).is_some_and(|s| {
                s.chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric() && c != '_')
            }) {
                return true;
            }
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CleanEntryKind {
    User,
    Assistant,
    Other,
}

/// Go `lastReplyAsks` from `cleanup.go`.
pub fn last_reply_asks(entries: &[(CleanEntryKind, &str)]) -> bool {
    for &(kind, text) in entries.iter().rev() {
        match kind {
            CleanEntryKind::User => return false,
            CleanEntryKind::Assistant => return reply_asks(text),
            CleanEntryKind::Other => {}
        }
    }
    false
}

/// Filter shared-checkout work files to only those touched by this session (Go `ownFiles`).
pub fn own_files(files: &[FileWork], mine: &BTreeSet<String>) -> Vec<FileWork> {
    files
        .iter()
        .filter(|f| mine.contains(&f.path))
        .cloned()
        .collect()
}

/// Summarize open uncommitted files and worktree leftovers (Go `openWork` tail).
pub fn open_work_summary(files: &[FileWork], left: &str) -> String {
    let mut parts = Vec::new();
    let n = files.iter().filter(|f| f.status == "uncommitted").count();
    if n > 0 {
        parts.push(plural(n, "uncommitted file"));
    }
    if !left.is_empty() {
        parts.push(left.to_owned());
    }
    parts.join(" and ")
}

/// Go `leaveAfterReflecting` from `hub.go`.
pub fn leave_after_reflecting(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => "1 operator session leaves once it reflects.".into(),
        n => format!("{n} operator sessions leave once they reflect."),
    }
}

/// Go `cleanResult` from `cleanup.go`.
pub fn clean_result(archive: bool, done: usize, reflecting: usize) -> String {
    let verb = if archive { "Archived " } else { "Cleared " };
    match (done > 0, reflecting > 0) {
        (true, true) => format!(
            "{verb}{}. {}",
            plural(done, "session"),
            leave_after_reflecting(reflecting)
        ),
        (true, false) => format!("{verb}{}.", plural(done, "session")),
        (false, true) => leave_after_reflecting(reflecting),
        (false, false) => "Nothing to clean up.".into(),
    }
}

impl<R: Runner> Direct<R> {
    /// Go `Hub.branchState`: checks whether a worktree's branch is pushed with unmerged commits
    /// and whether it has an open PR or no PR. Returns `(open_pr_url, pushed_no_pr_branch)`.
    pub fn branch_state(
        &self,
        w: &Worktree,
        cloud: bool,
        which: impl Fn(&str) -> bool,
    ) -> Result<(String, String)> {
        if w.worktree.is_empty() || w.repo.is_empty() || cloud {
            return Ok((String::new(), String::new()));
        }
        let top = self.worktree_top(w);
        let branch = self
            .git(&top, &["rev-parse", "--abbrev-ref", "HEAD"])?
            .trim()
            .to_owned();
        if branch.is_empty() || branch == "HEAD" {
            return Ok((String::new(), String::new()));
        }
        let remote = format!("refs/remotes/origin/{branch}");
        if self
            .git(&w.repo, &["rev-parse", "--verify", "--quiet", &remote])
            .is_err()
        {
            return Ok((String::new(), String::new()));
        }
        let files = self.git(&w.repo, &["diff", "--name-only", &format!("HEAD...{remote}")])?;
        if files.trim().is_empty() {
            return Ok((String::new(), String::new()));
        }
        let mut args = vec!["diff", "--name-only", "HEAD", &remote, "--"];
        let file_fields: Vec<&str> = files.split_whitespace().collect();
        args.extend(file_fields);
        let left = self.git(&w.repo, &args)?;
        if left.trim().is_empty() {
            return Ok((String::new(), String::new()));
        }
        let url = self
            .git(&w.repo, &["remote", "get-url", "origin"])
            .unwrap_or_default();
        let cli = forge_cli(&url);
        if cli.is_empty() {
            return Ok((String::new(), branch));
        }
        if !which(cli) {
            bail!("{cli} is not installed");
        }
        let (state, link) = self.pr_state(&top, cli, &branch)?;
        if state.is_empty() {
            Ok((String::new(), branch))
        } else if state == "open" || state == "opened" {
            Ok((link, String::new()))
        } else {
            Ok((String::new(), String::new()))
        }
    }

    /// Go `Hub.prState`: returns `(lowercase_state, url)` or `("", "")` if no PR exists.
    pub fn pr_state(&self, top: &str, cli: &str, branch: &str) -> Result<(String, String)> {
        let out = if cli == "glab" {
            match self.forge(top, "", &["glab", "mr", "view", branch, "--output", "json"]) {
                Ok(o) => o,
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("no open merge request") || msg.contains("not found") {
                        return Ok((String::new(), String::new()));
                    }
                    return Err(e);
                }
            }
        } else {
            match self.forge(top, "", &["gh", "pr", "view", branch, "--json", "state,url"]) {
                Ok(o) => o,
                Err(e) => {
                    if e.to_string().contains("no pull requests found") {
                        return Ok((String::new(), String::new()));
                    }
                    return Err(e);
                }
            }
        };
        #[derive(Deserialize)]
        struct View {
            #[serde(default)]
            state: String,
            #[serde(default)]
            url: String,
            #[serde(default)]
            web_url: String,
        }
        let v: View = serde_json::from_str(&out)?;
        let url = if v.url.is_empty() { v.web_url } else { v.url };
        Ok((v.state.to_lowercase(), url))
    }
}
