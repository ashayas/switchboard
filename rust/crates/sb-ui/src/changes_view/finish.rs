//! Port of the UI portions of finish.go: Pull request / Merge request / Squash merge
//! menu items, focus header chip, PR dialog workflow, and tile finish status formatting.
//! Uses `sb_repo::finish` for pure step/draft/forge logic.

use std::cell::RefCell;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{bail, Result};
use caution::gfx::FontOpts;
use caution::{
    button, dialog, glass, hstack, label, px, text_field, textarea, vstack, Align, ContextItem,
    Node, A,
};
use sb_core::{Agent, FinishStatus, FinishStep as CoreFinishStep, Hub, Meta, PrDraft, Snapshot};
use sb_repo::finish::{draft_needs, forge_cli, next_step, FinishStep};

use crate::changes_view::refresh_changes;
use crate::icons::{IC_LAYERS, IC_SEND};
use crate::measure::{drawn_w, icon};
use crate::notes_view::short_path;
use crate::view::{clip, fill, PrDialog, View};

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

/// Port of Go `finishTitle(cli)`.
pub fn finish_title(cli: &str) -> String {
    let n = finish_noun(cli);
    if n.is_empty() {
        return String::new();
    }
    let mut chars = n.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

pub(crate) fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

pub(crate) fn short_path_on(on: &str, p: &str) -> String {
    if on.is_empty() {
        return short_path(p);
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() > 4 {
        format!("…/{}", parts[parts.len() - 3..].join("/"))
    } else {
        p.to_string()
    }
}

pub(crate) fn label_w(s: &str, size: f64, weight: i32) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    drawn_w(
        s,
        size,
        FontOpts {
            weight,
            ..Default::default()
        },
    )
    .ceil()
        + 1.0
}

pub(crate) fn one_line(s: &str) -> String {
    let s = s.trim();
    let s = match s.find('\n') {
        Some(i) => format!("{} …", &s[..i]),
        None => s.to_string(),
    };
    let r: Vec<char> = s.chars().collect();
    if r.len() > 160 {
        let mut out: String = r[..160].iter().collect();
        out.push('…');
        out
    } else {
        s
    }
}

fn step_to_core(s: FinishStep) -> CoreFinishStep {
    CoreFinishStep(match s {
        FinishStep::Empty => 0,
        FinishStep::Open => 1,
        FinishStep::Commit => 2,
        FinishStep::Show => 3,
        FinishStep::CommitPush => 4,
    })
}

fn draft_has(d: &PrDraft, needs: &[&str]) -> bool {
    needs.iter().all(|n| match *n {
        "commit" => !d.commit.trim().is_empty(),
        "title" => !d.title.trim().is_empty(),
        _ => true,
    })
}

fn worktree_top(m: &Meta) -> &str {
    if m.worktree.is_empty() {
        &m.cwd
    } else {
        &m.worktree
    }
}

/// Port of Go `prCheck` / `prInfo` (finish.go).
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

/// Port of Go `branchState` (finish.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchState {
    pub dirty: Vec<String>,
    pub ahead: i32,
    pub base: String,
}

fn which_local(bin: &str) -> bool {
    let Ok(path) = std::env::var("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return true;
        }
    }
    false
}

/// Port of Go `(h *Hub) finishCLI(m Meta) string`.
pub fn finish_cli(hub: &Arc<Hub>, m: &Meta) -> String {
    if !hub.settings().finish
        || m.worktree.is_empty()
        || m.work_branch.is_empty()
        || m.repo.is_empty()
        || m.cloud.is_some()
    {
        return String::new();
    }
    let url = sb_repo::Direct::default()
        .git(&m.repo, &["remote", "get-url", "origin"])
        .unwrap_or_default();
    let cli = forge_cli(&url);
    if cli.is_empty() {
        return "local".to_string();
    }
    if m.host.is_empty() && !which_local(cli) {
        return String::new();
    }
    cli.to_string()
}

pub fn base_branch(m: &Meta) -> String {
    let up = sb_repo::Direct::default().upstream_ref(&m.repo);
    up.strip_prefix("refs/remotes/origin/")
        .unwrap_or(&up)
        .to_string()
}

fn run_forge(m: &Meta, stdin: &str, argv: &[&str]) -> Result<String> {
    use std::io::Write;
    let mut child = Command::new(argv[0])
        .args(&argv[1..])
        .current_dir(worktree_top(m))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut s) = child.stdin.take() {
        s.write_all(stdin.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg = if stderr.is_empty() {
            format!("{} exited with status {}", argv[0], out.status.code().unwrap_or(-1))
        } else {
            stderr
        };
        bail!("{msg}");
    }
    Ok(stdout)
}

/// Port of Go `(h *Hub) readPR(m, cli)`.
pub fn read_pr(m: &Meta, cli: &str) -> Result<Option<PrInfo>> {
    let b = &m.work_branch;
    if cli == "glab" {
        let out = match run_forge(m, "", &["glab", "mr", "view", b, "--output", "json"]) {
            Ok(o) => o,
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("no open merge request") || msg.contains("not found") {
                    return Ok(None);
                }
                return Err(e);
            }
        };
        let v: serde_json::Value = serde_json::from_str(&out)?;
        let mut p = PrInfo {
            url: v["web_url"].as_str().unwrap_or("").to_string(),
            state: v["state"].as_str().unwrap_or("").to_string(),
            ..Default::default()
        };
        match run_forge(m, "", &["glab", "ci", "status", "--branch", b]) {
            Ok(t) => p.checks_err = t.trim().to_string(),
            Err(e) => p.checks_err = e.to_string(),
        }
        return Ok(Some(p));
    }
    let out = match run_forge(m, "", &["gh", "pr", "view", b, "--json", "url,state"]) {
        Ok(o) => o,
        Err(e) => {
            if e.to_string().contains("no pull requests found") {
                return Ok(None);
            }
            return Err(e);
        }
    };
    let v: serde_json::Value = serde_json::from_str(&out)?;
    let mut p = PrInfo {
        url: v["url"].as_str().unwrap_or("").to_string(),
        state: v["state"].as_str().unwrap_or("").to_lowercase(),
        ..Default::default()
    };
    let res = Command::new("gh")
        .args(["pr", "checks", b, "--json", "name,bucket"])
        .current_dir(worktree_top(m))
        .output();
    if let Ok(out) = res {
        let stdout = String::from_utf8_lossy(&out.stdout);
        if let Ok(list) = serde_json::from_str::<Vec<serde_json::Value>>(&stdout) {
            if !list.is_empty() {
                for c in list {
                    p.checks.push(PrCheck {
                        name: c["name"].as_str().unwrap_or("").to_string(),
                        result: c["bucket"].as_str().unwrap_or("").to_string(),
                    });
                }
                return Ok(Some(p));
            }
        }
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !err.is_empty() {
                p.checks_err = err;
            }
        }
    }
    Ok(Some(p))
}

/// Port of Go `pushBranch(m)`.
pub fn push_branch(m: &Meta) -> Result<()> {
    sb_repo::Direct::default().git_env(
        worktree_top(m),
        &["GIT_TERMINAL_PROMPT=0".to_string()],
        &["push", "-u", "origin", &m.work_branch],
        true,
    )?;
    Ok(())
}

/// Port of Go `(h *Hub) openPR(m, cli, d)`.
pub fn open_pr(m: &Meta, cli: &str, d: &PrDraft) -> Result<()> {
    push_branch(m)?;
    let base = base_branch(m);
    if cli == "glab" {
        let mut argv = vec![
            "glab",
            "mr",
            "create",
            "--source-branch",
            &m.work_branch,
            "--title",
            &d.title,
            "--description",
            &d.body,
            "--yes",
        ];
        if !base.is_empty() {
            argv.push("--target-branch");
            argv.push(&base);
        }
        run_forge(m, "", &argv)?;
        return Ok(());
    }
    let mut argv = vec![
        "gh",
        "pr",
        "create",
        "--head",
        &m.work_branch,
        "--title",
        &d.title,
        "--body-file",
        "-",
    ];
    if !base.is_empty() {
        argv.push("--base");
        argv.push(&base);
    }
    run_forge(m, &d.body, &argv)?;
    Ok(())
}

/// Port of Go `readBranch(m, cli)`.
pub fn read_branch(m: &Meta, cli: &str) -> Result<BranchState> {
    let ops = sb_repo::Direct::default();
    let top = worktree_top(m);
    let tracked = ops.git(top, &["diff", "--name-only", "HEAD"])?;
    let untracked = ops.git(top, &["ls-files", "--others", "--exclude-standard"])?;
    let mut dirty: Vec<String> = tracked
        .lines()
        .chain(untracked.lines())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    dirty.sort();
    dirty.dedup();
    let mut st = BranchState {
        dirty,
        ahead: 0,
        base: format!("the branch checked out in {}", short_path_on(&m.host, &m.repo)),
    };
    let ref_name = if cli != "local" {
        let b = base_branch(m);
        if b.is_empty() {
            st.ahead = -1;
            return Ok(st);
        }
        let r = format!("origin/{b}");
        st.base = r.clone();
        r
    } else {
        "HEAD".to_string()
    };
    let n = ops.git(
        &m.repo,
        &["rev-list", "--count", &format!("{ref_name}..{}", m.work_branch)],
    )?;
    st.ahead = n.trim().parse().unwrap_or(0);
    Ok(st)
}

/// Port of Go `commitWork(m, msg)`.
pub fn commit_work(m: &Meta, msg: &str) -> Result<()> {
    let ops = sb_repo::Direct::default();
    let top = worktree_top(m);
    let b = ops
        .git(top, &["symbolic-ref", "--short", "HEAD"])
        .unwrap_or_default();
    if b != m.work_branch {
        let cur = if b.is_empty() { "a detached HEAD" } else { &b };
        bail!(
            "The worktree is on {cur}, not {}. Switch it back first",
            m.work_branch
        );
    }
    ops.git(top, &["add", "-A"])?;
    let text = if msg.trim().is_empty() {
        m.title.as_str()
    } else {
        msg.trim()
    };
    ops.git(top, &["commit", "-m", text])?;
    Ok(())
}

/// Port of Go `(h *Hub) mergePR(m, cli)`.
pub fn merge_pr(m: &Meta, cli: &str) -> Result<()> {
    if cli == "glab" {
        run_forge(m, "", &["glab", "mr", "merge", &m.work_branch, "--squash", "--yes"])?;
    } else {
        run_forge(m, "", &["gh", "pr", "merge", &m.work_branch, "--squash"])?;
    }
    Ok(())
}

/// Port of Go `(h *Hub) mergeLocal(m, msg)`.
pub fn merge_local(m: &Meta, msg: &str) -> Result<()> {
    let ops = sb_repo::Direct::default();
    let st = ops.git(&m.repo, &["status", "--porcelain", "--untracked-files=no"])?;
    if !st.is_empty() {
        bail!(
            "{} has uncommitted changes. Commit or stash them first",
            short_path_on(&m.host, &m.repo)
        );
    }
    let wt = sb_repo::Worktree {
        cwd: m.cwd.clone(),
        repo: m.repo.clone(),
        worktree: m.worktree.clone(),
        branch: m.work_branch.clone(),
        ignored: m.setup_ignored.clone(),
    };
    if let Ok(left) = ops.leftovers(&wt) {
        if left.contains("uncommitted") {
            bail!("The worktree has uncommitted changes. Commit them first");
        }
    }
    let conflicts = ops.conflicts(&wt)?;
    if !conflicts.is_empty() {
        bail!(
            "Merging would conflict in {}. Rebase the branch first",
            sb_repo::name_some(&conflicts, 5)
        );
    }
    if let Err(e) = ops.git(&m.repo, &["merge", "--squash", &m.work_branch]) {
        let _ = ops.git(&m.repo, &["reset", "--merge"]);
        return Err(e);
    }
    let text = if msg.trim().is_empty() {
        m.title.as_str()
    } else {
        msg.trim()
    };
    if let Err(e) = ops.git(&m.repo, &["commit", "--no-edit", "-m", text]) {
        let _ = ops.git(&m.repo, &["reset", "--merge"]);
        return Err(e);
    }
    Ok(())
}

fn edit_finish(a: &Arc<Agent>, create: Option<FinishStatus>, f: impl FnOnce(&mut FinishStatus)) {
    let changed = {
        let mut inner = a.mu.lock();
        if inner.finish.is_none() {
            if let Some(init) = create {
                inner.finish = Some(init);
            } else {
                return;
            }
        }
        if let Some(st) = inner.finish.as_mut() {
            f(st);
            st.rev += 1;
            true
        } else {
            false
        }
    };
    if changed {
        a.changed();
    }
}

fn clear_finish(a: &Arc<Agent>) {
    let had = a.mu.lock().finish.take().is_some();
    if had {
        a.changed();
    }
}

fn finish_failed(a: &Arc<Agent>, cli: &str, err: &anyhow::Error) {
    let msg = err.to_string();
    edit_finish(
        a,
        Some(FinishStatus {
            cli: cli.to_string(),
            ..Default::default()
        }),
        move |st| {
            st.cli = cli.to_string();
            st.busy = false;
            st.sent = false;
            st.err = msg;
        },
    );
}

/// Port of Go `(f *focusView) showFinish(cli)` for rendering the Focus header Finish chip.
pub fn show_finish_chip(
    chip: &Node,
    cli: &str,
    m: &Meta,
    on_open: impl Fn() + 'static,
) -> f64 {
    chip.clear();
    let lbl = finish_label(cli);
    if lbl.is_empty() {
        chip.w(0.0);
        return 0.0;
    }
    let (glyph, tip) = if cli == "local" {
        (
            IC_LAYERS,
            format!(
                "Squash merge this session's branch into {}",
                short_path_on(&m.host, &m.repo)
            ),
        )
    } else {
        (
            IC_SEND,
            format!("Open a {} for {}", lbl.to_lowercase(), m.work_branch),
        )
    };
    let w = label_w(lbl, 12.0, 550) + 37.0;
    chip.w(w).kids([
        hstack()
            .gap(6.0)
            .align(Align::Center)
            .anchor(A {
                left: px(9.0),
                center_y: px(0.0),
                ..A::default()
            })
            .kids([
                icon(glyph, 13.0, "$inkDim"),
                label(lbl).font_size(12.0).weight(550).color("$inkDim"),
            ]),
        glass()
            .hover_fill("$hover")
            .anchor(fill())
            .tip(tip)
            .on_pick(move |_, _, _| on_open()),
    ]);
    w
}

/// Port of the finish-status branch of Go `statusLine` (tile.go / finish_test.go).
pub fn finish_status_line(s: &Snapshot) -> Option<(String, &'static str)> {
    let f = s.finish.as_ref()?;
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
        Some((format!("Preparing the {}  ·  ", finish_noun(&f.cli)), ""))
    } else {
        None
    }
}

struct PrDialogState {
    p: Option<PrInfo>,
    st: BranchState,
    step: FinishStep,
    job: Option<FinishStatus>,
    dr: Option<PrDraft>,
    drafted: bool,
    lines: usize,
    extra: f64,
}

impl View {
    /// Port of Go `(v *View) finishMenu(a)`.
    pub fn finish_menu(&self, a: &Arc<Agent>) -> Vec<ContextItem> {
        let m = a.snapshot().meta;
        let cli = finish_cli(&self.hub, &m);
        if cli.is_empty() {
            return Vec::new();
        }
        let title = if cli == "local" {
            format!("Squash merge into {}…", short_path_on(&m.host, &m.repo))
        } else {
            format!("{}…", finish_label(&cli))
        };
        let a_c = a.clone();
        let cli_c = cli.clone();
        vec![ContextItem::new(
            title,
            self.cb(move |v| v.open_pr_dialog(&a_c, &cli_c)),
        )]
    }

    /// Port of Go `(v *View) finishChanged(a, s)`.
    pub fn finish_changed(&mut self, a: &Arc<Agent>, s: &Snapshot) {
        if let Some(p) = self.pr_open.clone() {
            if Arc::ptr_eq(&p.a, a) && self.dialog.as_ref() == Some(&p.d) {
                (p.sync)();
                return;
            }
        }
        let Some(f) = &s.finish else {
            return;
        };
        let Some(draft) = &f.draft else {
            return;
        };
        if !f.err.is_empty() || self.pr_seen.get(&a.uid) == Some(draft) {
            return;
        }
        self.mark_seen(a, draft);
        if self.dialog.is_none() {
            let cli = f.cli.clone();
            self.open_pr_dialog(a, &cli);
        }
    }

    /// Port of Go `(v *View) markSeen(a, d)`.
    pub fn mark_seen(&mut self, a: &Arc<Agent>, d: &PrDraft) {
        self.pr_seen.insert(a.uid, d.clone());
    }

    /// Port of Go `(v *View) openPRDialog(a, cli)`.
    pub fn open_pr_dialog(&mut self, a: &Arc<Agent>, cli: &str) {
        let m = a.snapshot().meta;
        let cli = cli.to_string();
        let body = vstack().gap(6.0).align(Align::Stretch).anchor(A {
            left: px(20.0),
            right: px(20.0),
            top: px(16.0),
            ..A::default()
        });
        let buttons = hstack().gap(8.0).anchor(A {
            right: px(20.0),
            bottom: px(20.0),
            ..A::default()
        });
        let d = dialog(format!("{} for {}", finish_title(&cli), m.work_branch))
            .card_size(640.0, 300.0)
            .kids([body.clone(), buttons.clone()]);

        let state = Rc::new(RefCell::new(PrDialogState {
            p: None,
            st: BranchState::default(),
            step: FinishStep::Empty,
            job: None,
            dr: None,
            drafted: false,
            lines: 0,
            extra: 0.0,
        }));

        let view_weak = self.weak();
        let a_close = a.clone();
        let close_dialog: Rc<dyn Fn()> = Rc::new({
            let view_weak = view_weak.clone();
            move || {
                edit_finish(&a_close, None, |f| f.err.clear());
                if let Some(v) = view_weak.upgrade() {
                    v.borrow_mut().close_dialog();
                }
            }
        });

        let fit_fn = {
            let d = d.clone();
            let state = state.clone();
            Rc::new(move || {
                let st = state.borrow();
                d.card_size(640.0, (110.0 + (st.lines as f64) * 20.0 + st.extra).max(180.0));
            })
        };

        let reset_fn = {
            let body = body.clone();
            let buttons = buttons.clone();
            let state = state.clone();
            Rc::new(move || {
                {
                    let mut st = state.borrow_mut();
                    st.lines = 0;
                    st.extra = 0.0;
                }
                body.clear();
                buttons.clear();
            })
        };

        let line_fn = {
            let body = body.clone();
            let state = state.clone();
            let fit_fn = fit_fn.clone();
            Rc::new(move |text: &str, color: &str| {
                body.add(label(text).font_size(13.0).color(color).wrap());
                state.borrow_mut().lines += 1 + text.len() / 88;
                fit_fn();
            })
        };

        // Late-bound closures for mutual recursion (load <-> render <-> sync <-> ask).
        let load_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let render_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let sync_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let ask_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

        let finished_fn: Option<Rc<dyn Fn()>> = if cli == "local" {
            let view_weak = view_weak.clone();
            let a_fin = a.clone();
            Some(Rc::new(move || {
                if let Some(v) = view_weak.upgrade() {
                    let (hub, pinned) = {
                        let mut vb = v.borrow_mut();
                        vb.close_dialog();
                        (vb.hub.clone(), vb.pinned())
                    };
                    let a_cb = a_fin.clone();
                    let on_ready = pinned.map(|pv| {
                        Box::new(move || {
                            pv.update(move |v| v.borrow_mut().changes_ready(&a_cb));
                        }) as Box<dyn FnOnce() + Send>
                    });
                    refresh_changes(&hub, &a_fin, on_ready);
                }
            }))
        } else {
            None
        };

        // sync()
        {
            let state = state.clone();
            let a = a.clone();
            let view_weak = view_weak.clone();
            let render_slot = render_slot.clone();
            *sync_slot.borrow_mut() = Some(Rc::new(move || {
                let should_render = {
                    let mut st = state.borrow_mut();
                    if !st.drafted {
                        return;
                    }
                    let f = a.snapshot().finish;
                    if let Some(ref fs) = f {
                        if let Some(ref draft) = fs.draft {
                            if let Some(v) = view_weak.upgrade() {
                                v.borrow_mut().mark_seen(&a, draft);
                            }
                        }
                    }
                    let same_rev = match (&f, &st.job) {
                        (None, None) => true,
                        (Some(a), Some(b)) => a.rev == b.rev,
                        _ => false,
                    };
                    if same_rev {
                        return;
                    }
                    let draft_changed = match (&f, &st.job) {
                        (Some(a), Some(b)) => a.draft != b.draft,
                        _ => true,
                    };
                    if draft_changed {
                        st.dr = f.as_ref().and_then(|fs| fs.draft.clone());
                    }
                    st.job = f;
                    true
                };
                if should_render {
                    if let Some(r) = render_slot.borrow().clone() {
                        r();
                    }
                }
            }));
        }

        // ask()
        {
            let a = a.clone();
            let cli = cli.clone();
            let state = state.clone();
            let sync_slot = sync_slot.clone();
            *ask_slot.borrow_mut() = Some(Rc::new(move || {
                let step = state.borrow().step;
                edit_finish(
                    &a,
                    Some(FinishStatus {
                        cli: cli.clone(),
                        step: step_to_core(step),
                        busy: true,
                        ..Default::default()
                    }),
                    |st| {
                        st.cli = cli.clone();
                        st.step = step_to_core(step);
                        st.busy = true;
                        st.sent = false;
                        st.err.clear();
                    },
                );
                if let Some(s) = sync_slot.borrow().clone() {
                    s();
                }
            }));
        }

        // render()
        {
            let state = state.clone();
            let m = m.clone();
            let cli = cli.clone();
            let a = a.clone();
            let d = d.clone();
            let body = body.clone();
            let buttons = buttons.clone();
            let view_weak = view_weak.clone();
            let reset_fn = reset_fn.clone();
            let line_fn = line_fn.clone();
            let fit_fn = fit_fn.clone();
            let close_dialog = close_dialog.clone();
            let load_slot = load_slot.clone();
            let ask_slot = ask_slot.clone();
            let finished_fn = finished_fn.clone();

            *render_slot.borrow_mut() = Some(Rc::new(move || {
                reset_fn();
                let close_cb = close_dialog.clone();
                buttons.add(button("Close").on_click(move || close_cb()));

                let (p, st_branch, step, job, dr_snapshot) = {
                    let st = state.borrow();
                    (
                        st.p.clone(),
                        st.st.clone(),
                        st.step,
                        st.job.clone(),
                        st.dr.clone(),
                    )
                };

                if let Some(ref pr) = p {
                    line_fn(&pr.url, "$ink");
                    line_fn(&format!("State: {}", pr.state), "$inkDim");
                    if pr.state == "merged" {
                        line_fn(
                            "Once the session finishes, Clean up can remove it with its worktree and branch.",
                            "$inkDim",
                        );
                    }
                    if pr.checks.is_empty() && !pr.checks_err.is_empty() {
                        line_fn(&clip(&pr.checks_err, 400), "$inkDim");
                    }
                    for c in &pr.checks {
                        let color = match c.result.as_str() {
                            "pass" => "$stReady",
                            "fail" | "cancel" => "$stFail",
                            "pending" => "$stNeed",
                            _ => "$inkDim",
                        };
                        line_fn(&format!("{}: {}", c.name, c.result), color);
                    }
                }

                let make_act = |lbl: String, primary: bool, run: Arc<dyn Fn(PrDraft) -> Result<()> + Send + Sync>| -> Node {
                    let b = button(&lbl);
                    if primary {
                        b.primary();
                    }
                    let state = state.clone();
                    let a = a.clone();
                    let cli = cli.clone();
                    let d = d.clone();
                    let view_weak = view_weak.clone();
                    let reset_fn = reset_fn.clone();
                    let line_fn = line_fn.clone();
                    let buttons = buttons.clone();
                    let close_dialog = close_dialog.clone();
                    let load_slot = load_slot.clone();
                    let finished_fn = finished_fn.clone();
                    let lbl_c = lbl.clone();
                    b.on_click(move || {
                        let use_draft = {
                            let mut st = state.borrow_mut();
                            st.drafted = false;
                            st.dr.clone().unwrap_or_default()
                        };
                        edit_finish(&a, None, |f| f.err.clear());
                        reset_fn();
                        line_fn(&format!("{lbl_c}…"), "$inkDim");
                        let pinned = view_weak.upgrade().and_then(|v| v.borrow().pinned());
                        let a_bg = a.clone();
                        let cli_bg = cli.clone();
                        let run_bg = run.clone();
                        let d_done = d.clone();
                        let reset_done = reset_fn.clone();
                        let line_done = line_fn.clone();
                        let buttons_done = buttons.clone();
                        let close_done = close_dialog.clone();
                        let load_done = load_slot.clone();
                        let finished_done = finished_fn.clone();
                        // Pin UI continuations to session thread if attached.
                        let sess = view_weak.upgrade().and_then(|v| v.borrow().s.clone());
                        let view_done = view_weak.clone();
                        let finish_ui = sess.map(|s| {
                            s.pin(move |err: Option<String>| {
                                let same_dlg = pinned
                                    .as_ref()
                                    .is_some()
                                    && view_done
                                        .upgrade()
                                        .is_some_and(|v| v.borrow().dialog.as_ref() == Some(&d_done));
                                if !same_dlg {
                                    return;
                                }
                                if let Some(msg) = err {
                                    reset_done();
                                    line_done(&msg, "$stFail");
                                    let c1 = close_done.clone();
                                    let l1 = load_done.clone();
                                    buttons_done.kids([
                                        button("Close").on_click(move || c1()),
                                        button("Try again").on_click(move || {
                                            if let Some(l) = l1.borrow().clone() {
                                                l();
                                            }
                                        }),
                                    ]);
                                    return;
                                }
                                if let Some(ref fin) = finished_done {
                                    fin();
                                } else if let Some(l) = load_done.borrow().clone() {
                                    l();
                                }
                            })
                        });
                        std::thread::spawn(move || {
                            let res = run_bg(use_draft);
                            let err_msg = match res {
                                Ok(()) => {
                                    clear_finish(&a_bg);
                                    None
                                }
                                Err(e) => {
                                    finish_failed(&a_bg, &cli_bg, &e);
                                    Some(e.to_string())
                                }
                            };
                            if let Some(pui) = finish_ui {
                                pui.update(move |f| f(err_msg));
                            }
                        });
                    })
                };

                let noun = finish_noun(&cli);
                match step {
                    FinishStep::Empty => {
                        let tail = if cli == "local" {
                            "merge".to_string()
                        } else {
                            format!("open a {noun} for")
                        };
                        line_fn(
                            &format!(
                                "{} has no commits ahead of {} and no uncommitted changes, so there is nothing to {tail}.",
                                m.work_branch, st_branch.base
                            ),
                            "$inkDim",
                        );
                    }
                    FinishStep::Open | FinishStep::Commit | FinishStep::CommitPush => {
                        if !st_branch.dirty.is_empty() {
                            line_fn(
                                &format!(
                                    "{} in the worktree:",
                                    plural(st_branch.dirty.len(), "uncommitted change")
                                ),
                                "$ink",
                            );
                            for f in st_branch.dirty.iter().take(8) {
                                line_fn(f, "$inkDim");
                            }
                            if st_branch.dirty.len() > 8 {
                                line_fn(
                                    &format!("and {} more", st_branch.dirty.len() - 8),
                                    "$inkDim",
                                );
                            }
                        } else if cli == "local" {
                            line_fn(
                                &format!(
                                    "Commits every change on {} as one commit on the branch checked out in {}.",
                                    m.work_branch,
                                    short_path_on(&m.host, &m.repo)
                                ),
                                "$inkDim",
                            );
                        } else {
                            line_fn(
                                &format!(
                                    "{} has no open {noun}. Opening one pushes the branch.",
                                    m.work_branch
                                ),
                                "$inkDim",
                            );
                        }
                        if let Some(ref j) = job {
                            if !j.err.is_empty() {
                                line_fn(&j.err, "$stFail");
                            }
                        }
                        if dr_snapshot.is_none() && job.as_ref().is_none_or(|j| !j.busy) {
                            let ask_slot = ask_slot.clone();
                            buttons.add(button("Ask again").on_click(move || {
                                if let Some(a) = ask_slot.borrow().clone() {
                                    a();
                                }
                            }));
                        } else if dr_snapshot.is_none() && job.as_ref().is_some_and(|j| j.sent) {
                            line_fn(
                                "Asking the session to write the texts. If it asks for permission, answer it in the session.",
                                "$inkDim",
                            );
                        } else if dr_snapshot.is_none() {
                            line_fn(
                                "The session is in a turn. Switchboard asks it to write the texts when the turn ends.",
                                "$inkDim",
                            );
                        } else if let Some(dr) = dr_snapshot {
                            let needs = draft_needs(&cli, step);
                            if needs.contains(&"commit") {
                                body.add(
                                    label("Commit message")
                                        .font_size(12.0)
                                        .weight(550)
                                        .color("$inkDim"),
                                );
                                let st_c = state.clone();
                                body.add(textarea(&dr.commit).rows(3).on_input(move |s| {
                                    if let Some(d) = st_c.borrow_mut().dr.as_mut() {
                                        d.commit = s.to_string();
                                    }
                                }));
                                state.borrow_mut().extra += 26.0 + 66.0;
                                fit_fn();
                            }
                            if needs.contains(&"title") {
                                body.add(
                                    label(format!("{} title", finish_title(&cli)))
                                        .font_size(12.0)
                                        .weight(550)
                                        .color("$inkDim"),
                                );
                                let st_c = state.clone();
                                body.add(text_field(&dr.title).on_input(move |s| {
                                    if let Some(d) = st_c.borrow_mut().dr.as_mut() {
                                        d.title = s.to_string();
                                    }
                                }));
                                state.borrow_mut().extra += 26.0 + 30.0;
                                fit_fn();
                            }
                            if needs.contains(&"body") {
                                body.add(
                                    label("Description")
                                        .font_size(12.0)
                                        .weight(550)
                                        .color("$inkDim"),
                                );
                                let st_c = state.clone();
                                body.add(textarea(&dr.body).rows(10).on_input(move |s| {
                                    if let Some(d) = st_c.borrow_mut().dr.as_mut() {
                                        d.body = s.to_string();
                                    }
                                }));
                                state.borrow_mut().extra += 26.0 + 200.0;
                                fit_fn();
                            }
                            let mut action_lbl = match cli.as_str() {
                                "gh" => "Open pull request".to_string(),
                                "glab" => "Open merge request".to_string(),
                                "local" => "Squash merge".to_string(),
                                _ => String::new(),
                            };
                            if step == FinishStep::CommitPush {
                                action_lbl = "Push".to_string();
                            }
                            if step != FinishStep::Open && !action_lbl.is_empty() {
                                let mut chars = action_lbl.chars();
                                let first = chars.next().unwrap().to_lowercase().to_string();
                                action_lbl = format!("Commit and {first}{}", chars.as_str());
                            }
                            let ask_slot = ask_slot.clone();
                            buttons.add(button("Ask again").on_click(move || {
                                if let Some(a) = ask_slot.borrow().clone() {
                                    a();
                                }
                            }));
                            let m_bg = m.clone();
                            let cli_bg = cli.clone();
                            buttons.add(make_act(
                                action_lbl,
                                true,
                                Arc::new(move |use_d: PrDraft| {
                                    if step != FinishStep::Open {
                                        commit_work(&m_bg, &use_d.commit)?;
                                    }
                                    if step == FinishStep::CommitPush {
                                        push_branch(&m_bg)
                                    } else if cli_bg == "local" {
                                        merge_local(&m_bg, &use_d.commit)
                                    } else {
                                        open_pr(
                                            &m_bg,
                                            &cli_bg,
                                            &PrDraft {
                                                commit: String::new(),
                                                title: use_d.title.trim().to_string(),
                                                body: use_d.body,
                                            },
                                        )
                                    }
                                }),
                            ));
                        }
                    }
                    FinishStep::Show => {}
                }

                if let Some(ref pr) = p {
                    let url = pr.url.clone();
                    let view_url = view_weak.clone();
                    buttons.add(button("Open in browser").on_click(move || {
                        if let Some(v) = view_url.upgrade() {
                            if let Some(s) = &v.borrow().s {
                                s.open_url(&url);
                            }
                        }
                    }));
                    let load_slot = load_slot.clone();
                    buttons.add(button("Refresh").on_click(move || {
                        if let Some(l) = load_slot.borrow().clone() {
                            l();
                        }
                    }));
                    if pr.state == "open" || pr.state == "opened" {
                        let m_bg = m.clone();
                        let cli_bg = cli.clone();
                        buttons.add(make_act(
                            "Squash and merge".to_string(),
                            step != FinishStep::CommitPush,
                            Arc::new(move |_| merge_pr(&m_bg, &cli_bg)),
                        ));
                    }
                }
            }));
        }

        // load()
        {
            let state = state.clone();
            let m = m.clone();
            let cli = cli.clone();
            let a = a.clone();
            let d = d.clone();
            let sess_init = self.s.clone();
            let view_weak = view_weak.clone();
            let reset_fn = reset_fn.clone();
            let line_fn = line_fn.clone();
            let buttons = buttons.clone();
            let close_dialog = close_dialog.clone();
            let render_slot = render_slot.clone();
            let sync_slot = sync_slot.clone();
            let ask_slot = ask_slot.clone();
            let load_slot_self = load_slot.clone();

            *load_slot.borrow_mut() = Some(Rc::new(move || {
                state.borrow_mut().drafted = false;
                reset_fn();
                line_fn(&format!("Reading {}…", m.work_branch), "$inkDim");

                let Some(sess) = sess_init.clone() else {
                    return;
                };
                let state_ui = state.clone();
                let a_ui = a.clone();
                let cli_ui = cli.clone();
                let d_ui = d.clone();
                let view_ui = view_weak.clone();
                let reset_ui = reset_fn.clone();
                let line_ui = line_fn.clone();
                let buttons_ui = buttons.clone();
                let close_ui = close_dialog.clone();
                let render_ui = render_slot.clone();
                let sync_ui = sync_slot.clone();
                let ask_ui = ask_slot.clone();
                let load_ui = load_slot_self.clone();
                let pin_done = sess.pin(
                    move |(pr, branch, err): (Option<PrInfo>, BranchState, Option<String>)| {
                        let same = view_ui
                            .upgrade()
                            .is_some_and(|v| v.borrow().dialog.as_ref() == Some(&d_ui));
                        if !same {
                            return;
                        }
                        if let Some(msg) = err {
                            reset_ui();
                            line_ui(&msg, "$stFail");
                            let c1 = close_ui.clone();
                            let l1 = load_ui.clone();
                            buttons_ui.kids([
                                button("Close").on_click(move || c1()),
                                button("Try again").on_click(move || {
                                    if let Some(l) = l1.borrow().clone() {
                                        l();
                                    }
                                }),
                            ]);
                            return;
                        }
                        let pr_state = pr.as_ref().map(|p| p.state.as_str()).unwrap_or("");
                        let step = next_step(branch.dirty.len() as i32, branch.ahead, pr_state);
                        {
                            let mut st = state_ui.borrow_mut();
                            st.p = pr;
                            st.st = branch;
                            st.step = step;
                        }
                        if step == FinishStep::Empty || step == FinishStep::Show {
                            clear_finish(&a_ui);
                            if let Some(r) = render_ui.borrow().clone() {
                                r();
                            }
                            return;
                        }
                        {
                            let mut st = state_ui.borrow_mut();
                            st.drafted = true;
                            st.job = None;
                            st.dr = None;
                        }
                        let f = a_ui.snapshot().finish;
                        let reuse = f.as_ref().is_some_and(|fs| {
                            fs.cli == cli_ui
                                && (fs
                                    .draft
                                    .as_ref()
                                    .is_some_and(|dr| draft_has(dr, &draft_needs(&cli_ui, step)))
                                    || (fs.busy && fs.step == step_to_core(step)))
                        });
                        if reuse {
                            if let Some(s) = sync_ui.borrow().clone() {
                                s();
                            }
                        } else if let Some(ask) = ask_ui.borrow().clone() {
                            ask();
                        }
                    },
                );

                let m_bg = m.clone();
                let cli_bg = cli.clone();
                let a_bg = a.clone();
                std::thread::spawn(move || {
                    let pr_res = if cli_bg != "local" {
                        read_pr(&m_bg, &cli_bg)
                    } else {
                        Ok(None)
                    };
                    let br_res = read_branch(&m_bg, &cli_bg);
                    let (pr, br, err) = match (pr_res, br_res) {
                        (Ok(pr), Ok(br)) => (pr, br, None),
                        (Err(e), _) | (_, Err(e)) => {
                            finish_failed(&a_bg, &cli_bg, &e);
                            (None, BranchState::default(), Some(e.to_string()))
                        }
                    };
                    pin_done.update(move |f| f((pr, br, err)));
                });
            }));
        }

        let sync_cb = sync_slot.borrow().clone().unwrap();
        self.pr_open = Some(PrDialog {
            a: a.clone(),
            d: d.clone(),
            sync: sync_cb,
        });
        self.show_dialog(d);
        let load_fn = load_slot.borrow().clone();
        if let Some(load) = load_fn {
            load();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_core::State;

    #[test]
    fn test_finish_tile() {
        for (f, want, color) in [
            (
                FinishStatus {
                    cli: "gh".into(),
                    busy: true,
                    ..Default::default()
                },
                "Preparing the pull request",
                "",
            ),
            (
                FinishStatus {
                    cli: "gh".into(),
                    err: "The session stopped".into(),
                    ..Default::default()
                },
                "Pull request failed: The session stopped",
                "$stFail",
            ),
            (
                FinishStatus {
                    cli: "gh".into(),
                    draft: Some(PrDraft::default()),
                    ..Default::default()
                },
                "Pull request is ready to review",
                "$stReady",
            ),
        ] {
            let snap = Snapshot {
                state: State::Done,
                finish: Some(f.clone()),
                ..Default::default()
            };
            let (text, col) = finish_status_line(&snap).expect("finish status");
            assert!(text.starts_with(want), "{f:?}: got {text:?}");
            if !color.is_empty() {
                assert_eq!(col, color);
            }
        }
    }

    #[test]
    fn finish_chip_and_dialog_open_cleanly() {
        let hub = Hub::new(Default::default(), "");
        let a = Agent::new(
            Arc::downgrade(&hub),
            Meta {
                id: "a1".into(),
                title: "Fix".into(),
                work_branch: "fix-auth".into(),
                repo: "/tmp/repo".into(),
                worktree: "/tmp/wt".into(),
                ..Default::default()
            },
        );
        let chip = caution::panel();
        let w = show_finish_chip(&chip, "gh", &a.snapshot().meta, || {});
        assert!(w > 40.0);
        assert_eq!(show_finish_chip(&chip, "", &a.snapshot().meta, || {}), 0.0);

        let view = View::new(None, hub, false);
        view.borrow_mut().body = Some(caution::panel());
        view.borrow_mut().open_pr_dialog(&a, "gh");
        assert!(view.borrow().dialog.is_some());
        assert_eq!(
            view.borrow()
                .dialog
                .as_ref()
                .unwrap()
                .prop_str("title")
                .as_deref(),
            Some("Pull request for fix-auth")
        );
    }
}
