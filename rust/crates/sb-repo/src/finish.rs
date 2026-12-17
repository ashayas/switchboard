//! Finish / pull-request workflow and PR draft parsing/prompting (port of `finish.go` + `pr_draft.go`).
use crate::cleanup::and_list;
use crate::{name_some, one_line, Cmd, Direct, Runner, Worktree};
use anyhow::{bail, Result};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::time::Duration;

pub const FINISH_TIMEOUT: Duration = Duration::from_secs(120);
pub const DRAFT_LIMIT: Duration = Duration::from_secs(600);
pub const DRAFT_TICK: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FinishStep {
    #[default]
    Empty,
    Open,
    Commit,
    Show,
    CommitPush,
}

pub fn next_step(dirty: i32, ahead: i32, pr: &str) -> FinishStep {
    if dirty > 0 && (pr == "open" || pr == "opened") {
        FinishStep::CommitPush
    } else if !pr.is_empty() {
        FinishStep::Show
    } else if dirty > 0 {
        FinishStep::Commit
    } else if ahead == 0 {
        FinishStep::Empty
    } else {
        FinishStep::Open
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct PrDraft {
    pub commit: String,
    pub title: String,
    pub body: String,
}

pub fn draft_needs(cli: &str, step: FinishStep) -> Vec<&'static str> {
    if step == FinishStep::CommitPush || cli == "local" {
        vec!["commit"]
    } else if step == FinishStep::Commit {
        vec!["commit", "title", "body"]
    } else {
        vec!["title", "body"]
    }
}

impl PrDraft {
    pub fn has(&self, needs: &[&str]) -> bool {
        needs.iter().all(|n| match *n {
            "commit" => !self.commit.trim().is_empty(),
            "title" => !self.title.trim().is_empty(),
            _ => true,
        })
    }
}

/// Go `draftPrompt` from `pr_draft.go`.
pub fn draft_prompt(cli: &str, branch: &str, base: &str, step: FinishStep) -> String {
    let noun = match cli {
        "gh" => "pull request",
        "glab" => "merge request",
        _ => "",
    };
    let task = match (cli, step) {
        (_, FinishStep::CommitPush) => format!(
            "commit the uncommitted changes in this worktree on {branch} and push them to its open {noun}"
        ),
        ("local", FinishStep::Commit) => format!(
            "commit the uncommitted changes in this worktree on {branch}, then squash merge {branch} into {base} as one commit with the same message"
        ),
        ("local", _) => format!("squash merge {branch} into {base} as one commit"),
        (_, FinishStep::Commit) => format!(
            "commit the uncommitted changes in this worktree on {branch}, then open a {noun} from {branch} into {base}"
        ),
        _ => format!("open a {noun} from {branch} into {base}"),
    };
    let needs = draft_needs(cli, step);
    let names: Vec<String> = needs
        .iter()
        .map(|n| match *n {
            "commit" => "the commit message".to_owned(),
            "title" => format!("the {noun} title"),
            "body" => format!("the {noun} description"),
            _ => String::new(),
        })
        .collect();
    let mut b = String::new();
    b.push_str(&format!(
        "[switchboard] The user is about to {task}. Write {} for it.\n\n",
        and_list(&names)
    ));
    b.push_str("Follow this repository's conventions: its CLAUDE.md and any rules under .claude, ");
    if needs.contains(&"body") {
        b.push_str(&format!(
            "its {noun} template if it has one (such as .github/pull_request_template.md), the style of recently merged {noun}s ("
        ));
        if cli == "glab" {
            b.push_str("glab mr list --merged --per-page 10");
        } else {
            b.push_str("gh pr list --state merged --limit 10 --json title,body");
        }
        b.push_str("), ");
    }
    b.push_str("and the style of recent commits on the base branch. Describe the change itself. Do not mention cost, which agent wrote it, the prompts, or Switchboard. Do not commit, push or open anything yourself.\n\n");
    b.push_str("End your reply with exactly these marker lines, each section's text under its marker:\n\n");
    for n in needs {
        b.push_str(&format!("<<<{n}>>>\n...\n"));
    }
    b.push_str("<<<end>>>");
    b
}

pub fn parse_draft(text: &str, needs: &[&str]) -> Result<PrDraft> {
    let mut sections = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    let mut cur = "";
    let mut done = false;
    for line in text.split('\n') {
        if let Some(n) = line
            .trim()
            .strip_prefix("<<<")
            .and_then(|s| s.strip_suffix(">>>"))
        {
            if ["end", "commit", "title", "body"].contains(&n) {
                if n == "end" {
                    done = !cur.is_empty();
                    cur = "";
                    continue;
                }
                cur = n;
                done = false;
                sections.insert(n, vec![]);
                continue;
            }
        }
        if !cur.is_empty() {
            sections.entry(cur).or_default().push(line)
        }
    }
    let section = |n| {
        sections
            .get(n)
            .map(|v| v.join("\n").trim().to_owned())
            .unwrap_or_default()
    };
    let d = PrDraft {
        commit: section("commit"),
        title: section("title"),
        body: section("body"),
    };
    if !done {
        bail!("The session's reply did not end with the <<<end>>> marker")
    }
    for n in needs {
        if !d.has(&[n]) {
            bail!("The session's reply has no {n} section")
        }
    }
    Ok(d)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinishStatus {
    pub cli: String,
    pub step: FinishStep,
    pub busy: bool,
    pub sent: bool,
    pub draft: Option<PrDraft>,
    pub err: String,
    pub rev: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftEntryKind {
    User,
    Assistant,
    Error,
    Other,
}

#[derive(Clone, Debug)]
pub struct DraftEntry {
    pub kind: DraftEntryKind,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftSessionState {
    Done,
    Failed,
    Interrupted,
    Other,
}

/// Go `draftReply` from `pr_draft.go`.
pub fn draft_reply(
    state: DraftSessionState,
    err_text: &str,
    entries: &[DraftEntry],
    from: usize,
) -> Result<String> {
    let mut reply = Vec::new();
    for e in entries.get(from..).unwrap_or(&[]) {
        match e.kind {
            DraftEntryKind::Assistant => reply.push(e.text.as_str()),
            DraftEntryKind::Error => {
                bail!(
                    "The session stopped with an error before it finished the texts: {}",
                    one_line(&e.text)
                )
            }
            _ => {}
        }
    }
    match state {
        DraftSessionState::Failed => {
            if err_text.is_empty() {
                bail!("The session failed before it replied")
            }
            bail!("{err_text}")
        }
        DraftSessionState::Interrupted => {
            bail!("The session stopped before it finished the texts")
        }
        _ => Ok(reply.join("\n")),
    }
}

pub fn forge_cli(url: &str) -> &'static str {
    if url.contains("github.com") {
        "gh"
    } else if url.contains("gitlab") {
        "glab"
    } else {
        ""
    }
}

pub fn finish_label(cli: &str) -> &'static str {
    match cli {
        "gh" => "Pull request",
        "glab" => "Merge request",
        "local" => "Merge",
        _ => "",
    }
}

pub fn finish_noun(cli: &str) -> &'static str {
    match cli {
        "gh" => "pull request",
        "glab" => "merge request",
        "local" => "squash merge",
        _ => "",
    }
}

pub fn finish_title(cli: &str) -> String {
    let n = finish_noun(cli);
    let mut chars = n.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Tile status prefix & color for an active finish job (from `tile.go` `statusSpans`, tested by `TestFinishTile`).
pub fn finish_status_line(f: &FinishStatus) -> Option<(String, &'static str)> {
    if !f.err.is_empty() {
        Some((
            format!("{} failed: {}", finish_title(&f.cli), one_line(&f.err)),
            "$stFail",
        ))
    } else if f.draft.is_some() {
        Some((
            format!("{} is ready to review", finish_title(&f.cli)),
            "$stReady",
        ))
    } else if f.busy {
        Some((format!("Preparing the {}", finish_noun(&f.cli)), ""))
    } else {
        None
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrCheck {
    pub name: String,
    pub result: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrInfo {
    pub url: String,
    pub state: String,
    pub checks: Vec<PrCheck>,
    pub checks_err: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchState {
    pub dirty: Vec<String>,
    pub ahead: i32,
    pub base: String,
}

impl<R: Runner> Direct<R> {
    pub fn base_branch(&self, repo: &str) -> String {
        self.upstream_ref(repo)
            .strip_prefix("refs/remotes/origin/")
            .unwrap_or("")
            .to_owned()
    }

    pub fn forge(&self, top: &str, stdin: &str, argv: &[&str]) -> Result<String> {
        let r = self.runner.run(Cmd {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            dir: top.to_owned(),
            stdin: stdin.as_bytes().to_vec(),
            timeout: FINISH_TIMEOUT,
            ..Default::default()
        })?;
        let out = String::from_utf8_lossy(&r.out).into_owned();
        if r.code != 0 {
            let err_msg = String::from_utf8_lossy(&r.err).trim().to_owned();
            if err_msg.is_empty() {
                bail!("{} exited with status {}", argv[0], r.code);
            }
            bail!("{err_msg}");
        }
        Ok(out)
    }

    /// Runs a forge CLI and returns `(stdout, err_message)` even when exit code is non-zero
    /// (needed for `gh pr checks`, which exits non-zero while checks are pending/failing).
    pub(crate) fn forge_raw(&self, top: &str, stdin: &str, argv: &[&str]) -> Result<(String, Option<String>)> {
        let r = self.runner.run(Cmd {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            dir: top.to_owned(),
            stdin: stdin.as_bytes().to_vec(),
            timeout: FINISH_TIMEOUT,
            ..Default::default()
        })?;
        let out = String::from_utf8_lossy(&r.out).into_owned();
        if r.code != 0 {
            let err_msg = String::from_utf8_lossy(&r.err).trim().to_owned();
            let err_msg = if err_msg.is_empty() {
                format!("{} exited with status {}", argv[0], r.code)
            } else {
                err_msg
            };
            Ok((out, Some(err_msg)))
        } else {
            Ok((out, None))
        }
    }

    pub fn finish_cli(
        &self,
        enabled: bool,
        w: &Worktree,
        cloud: bool,
        which: impl Fn(&str) -> bool,
    ) -> &'static str {
        if !enabled || w.worktree.is_empty() || w.branch.is_empty() || w.repo.is_empty() || cloud {
            return "";
        }
        let url = self
            .git(&w.repo, &["remote", "get-url", "origin"])
            .unwrap_or_default();
        let cli = forge_cli(&url);
        if cli.is_empty() {
            return "local";
        }
        if !which(cli) {
            return "";
        }
        cli
    }

    pub fn read_pr(&self, top: &str, branch: &str, cli: &str) -> Result<Option<PrInfo>> {
        if cli == "glab" {
            let out = match self.forge(top, "", &["glab", "mr", "view", branch, "--output", "json"])
            {
                Ok(o) => o,
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("no open merge request") || msg.contains("not found") {
                        return Ok(None);
                    }
                    return Err(e);
                }
            };
            #[derive(Deserialize)]
            struct GlabMr {
                #[serde(default)]
                web_url: String,
                #[serde(default)]
                state: String,
            }
            let v: GlabMr = serde_json::from_str(&out)?;
            let mut p = PrInfo {
                url: v.web_url,
                state: v.state,
                ..Default::default()
            };
            match self.forge(top, "", &["glab", "ci", "status", "--branch", branch]) {
                Ok(text) => p.checks_err = text.trim().to_owned(),
                Err(e) => p.checks_err = e.to_string(),
            }
            return Ok(Some(p));
        }
        let out = match self.forge(top, "", &["gh", "pr", "view", branch, "--json", "url,state"]) {
            Ok(o) => o,
            Err(e) => {
                if e.to_string().contains("no pull requests found") {
                    return Ok(None);
                }
                return Err(e);
            }
        };
        #[derive(Deserialize)]
        struct GhPr {
            #[serde(default)]
            url: String,
            #[serde(default)]
            state: String,
        }
        let v: GhPr = serde_json::from_str(&out)?;
        let mut p = PrInfo {
            url: v.url,
            state: v.state.to_lowercase(),
            ..Default::default()
        };
        if let Ok((out, err_opt)) =
            self.forge_raw(top, "", &["gh", "pr", "checks", branch, "--json", "name,bucket"])
        {
            #[derive(Deserialize)]
            struct GhCheck {
                #[serde(default)]
                name: String,
                #[serde(default)]
                bucket: String,
            }
            if let Ok(list) = serde_json::from_str::<Vec<GhCheck>>(&out) {
                if !list.is_empty() {
                    p.checks = list
                        .into_iter()
                        .map(|c| PrCheck {
                            name: c.name,
                            result: c.bucket,
                        })
                        .collect();
                    return Ok(Some(p));
                }
            }
            if let Some(err) = err_opt {
                p.checks_err = err;
            }
        }
        Ok(Some(p))
    }

    pub fn push_branch(&self, top: &str, branch: &str) -> Result<()> {
        let env = ["GIT_TERMINAL_PROMPT=0".to_owned()];
        self.git_env(top, &env, &["push", "-u", "origin", branch], true)?;
        Ok(())
    }

    pub fn open_pr(
        &self,
        repo: &str,
        top: &str,
        branch: &str,
        cli: &str,
        d: &PrDraft,
    ) -> Result<()> {
        self.push_branch(top, branch)?;
        let base = self.base_branch(repo);
        if cli == "glab" {
            let mut argv = vec![
                "glab",
                "mr",
                "create",
                "--source-branch",
                branch,
                "--title",
                &d.title,
                "--description",
                &d.body,
                "--yes",
            ];
            if !base.is_empty() {
                argv.extend(["--target-branch", &base]);
            }
            self.forge(top, "", &argv)?;
            return Ok(());
        }
        let mut argv = vec![
            "gh",
            "pr",
            "create",
            "--head",
            branch,
            "--title",
            &d.title,
            "--body-file",
            "-",
        ];
        if !base.is_empty() {
            argv.extend(["--base", &base]);
        }
        self.forge(top, &d.body, &argv)?;
        Ok(())
    }

    pub fn read_branch(
        &self,
        repo: &str,
        repo_display: &str,
        top: &str,
        branch: &str,
        cli: &str,
    ) -> Result<BranchState> {
        let tracked = self.git(top, &["diff", "--name-only", "HEAD"])?;
        let untracked = self.git(top, &["ls-files", "--others", "--exclude-standard"])?;
        let dirty: Vec<String> = tracked
            .split('\n')
            .chain(untracked.split('\n'))
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut st = BranchState {
            dirty,
            ahead: 0,
            base: format!("the branch checked out in {repo_display}"),
        };
        let rev_ref = if cli != "local" {
            let b = self.base_branch(repo);
            if b.is_empty() {
                st.ahead = -1;
                return Ok(st);
            }
            let r = format!("origin/{b}");
            st.base = r.clone();
            r
        } else {
            "HEAD".to_owned()
        };
        let n = self.git(repo, &["rev-list", "--count", &format!("{rev_ref}..{branch}")])?;
        st.ahead = n.parse()?;
        Ok(st)
    }

    pub fn commit_work(
        &self,
        top: &str,
        branch: &str,
        msg: &str,
        fallback_title: &str,
    ) -> Result<()> {
        let cur = self
            .git(top, &["symbolic-ref", "--short", "HEAD"])
            .unwrap_or_default();
        if cur != branch {
            let shown = if cur.is_empty() {
                "a detached HEAD"
            } else {
                cur.as_str()
            };
            bail!("The worktree is on {shown}, not {branch}. Switch it back first");
        }
        self.git(top, &["add", "-A"])?;
        let text = msg.trim();
        let text = if text.is_empty() {
            fallback_title
        } else {
            text
        };
        self.git(top, &["commit", "-m", text])?;
        Ok(())
    }

    pub fn merge_pr(&self, top: &str, branch: &str, cli: &str) -> Result<()> {
        if cli == "glab" {
            self.forge(top, "", &["glab", "mr", "merge", branch, "--squash", "--yes"])?;
        } else {
            self.forge(top, "", &["gh", "pr", "merge", branch, "--squash"])?;
        }
        Ok(())
    }

    pub fn merge_local(
        &self,
        w: &Worktree,
        repo_display: &str,
        msg: &str,
        fallback_title: &str,
    ) -> Result<()> {
        let st = self.git(&w.repo, &["status", "--porcelain", "--untracked-files=no"])?;
        if !st.is_empty() {
            bail!("{repo_display} has uncommitted changes. Commit or stash them first");
        }
        if let Ok(left) = self.leftovers(w) {
            if left.contains("uncommitted") {
                bail!("The worktree has uncommitted changes. Commit them first");
            }
        }
        let conflicts = self.conflicts(w)?;
        if !conflicts.is_empty() {
            bail!(
                "Merging would conflict in {}. Rebase the branch first",
                name_some(&conflicts, 5)
            );
        }
        if let Err(e) = self.git(&w.repo, &["merge", "--squash", &w.branch]) {
            let _ = self.git(&w.repo, &["reset", "--merge"]);
            return Err(e);
        }
        let text = msg.trim();
        let text = if text.is_empty() {
            fallback_title
        } else {
            text
        };
        if let Err(e) = self.git(&w.repo, &["commit", "--no-edit", "-m", text]) {
            let _ = self.git(&w.repo, &["reset", "--merge"]);
            return Err(e);
        }
        Ok(())
    }
}
