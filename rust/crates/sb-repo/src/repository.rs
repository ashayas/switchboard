use crate::*;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Worktree {
    pub cwd: String,
    pub repo: String,
    pub worktree: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<String>,
}
#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Added {
    pub path: String,
    pub branch: String,
    pub top: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}
#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Bases {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote: Vec<String>,
}
#[derive(Default, Debug, Serialize, Deserialize)]
pub struct SetupIn {
    pub repo: String,
    pub top: String,
    #[serde(default)]
    pub copy: Vec<String>,
    #[serde(default)]
    pub command: String,
}
#[derive(Default, Debug, Serialize, Deserialize)]
pub struct SetupOut {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub err: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tail: String,
}
fn join(a: &str, b: &str) -> String {
    Path::new(a).join(b).to_string_lossy().into()
}
fn missing(e: &anyhow::Error) -> bool {
    if e.downcast_ref::<sb_hosts::HostError>()
        .is_some_and(|e| e.is_not_exist())
    {
        return true;
    }
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}
fn is_deadline(e: &anyhow::Error) -> bool {
    if e.downcast_ref::<sb_hosts::HostError>()
        .is_some_and(|e| e.is_deadline_exceeded())
    {
        return true;
    }
    let msg = e.to_string();
    msg.contains("deadline") || msg.contains("did not answer")
}
fn counted(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}
impl<R: Runner> Direct<R> {
    pub fn snapshot_tree(&self, dir: &str) -> Result<String> {
        let tmp = self.runner.temp_file()?;
        let result = (|| {
            let seeded = self
                .git(
                    dir,
                    &["rev-parse", "--path-format=absolute", "--git-path", "index"],
                )
                .ok()
                .is_some_and(|idx| self.runner.copy(&idx, &tmp).is_ok());
            if !seeded {
                let _ = self.runner.remove(&tmp);
            }
            let env = vec![format!("GIT_INDEX_FILE={tmp}")];
            self.git_env(dir, &env, &["add", "-A", "."], true)?;
            self.git_env(dir, &env, &["write-tree"], true)
        })();
        let _ = self.runner.remove(&tmp);
        result
    }
    pub fn snapshot(&self, cwd: &str) -> Result<(String, String)> {
        let top = self
            .top(cwd)
            .map_err(|_| anyhow::anyhow!("not in a git repository"))?;
        let tree = self.snapshot_tree(&top)?;
        Ok((top, tree))
    }
    pub fn checkpoint(&self, dir: &str, r: &str) -> Result<String> {
        let top = self.top(dir)?;
        let tree = self.snapshot_tree(&top)?;
        let mut args = vec!["commit-tree", &tree, "-m", "switchboard checkpoint"];
        let head = self
            .git(&top, &["rev-parse", "--verify", "-q", "HEAD"])
            .unwrap_or_default();
        if !head.is_empty() {
            args.extend(["-p", &head]);
        }
        let env = [
            "GIT_AUTHOR_NAME=switchboard",
            "GIT_AUTHOR_EMAIL=switchboard@localhost",
            "GIT_COMMITTER_NAME=switchboard",
            "GIT_COMMITTER_EMAIL=switchboard@localhost",
        ]
        .map(String::from);
        let sha = self.git_env(&top, &env, &args, true)?;
        self.git(&top, &["update-ref", r, &sha])?;
        Ok(sha)
    }
    pub fn restore(&self, dir: &str, sha: &str) -> Result<()> {
        let top = self.top(dir)?;
        let now = self.snapshot_tree(&top)?;
        let tree = format!("{sha}^{{tree}}");
        let added = self.git(
            &top,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "--diff-filter=A",
                &tree,
                &now,
            ],
        )?;
        let tmp = self.runner.temp_file()?;
        let _ = self.runner.remove(&tmp);
        let result = (|| {
            let env = vec![format!("GIT_INDEX_FILE={tmp}")];
            self.git_env(&top, &env, &["read-tree", &tree], true)?;
            self.git_env(&top, &env, &["checkout-index", "-a", "-f"], true)?;
            for p in added.lines() {
                let _ = self.runner.remove(&join(&top, p));
            }
            Ok(())
        })();
        let _ = self.runner.remove(&tmp);
        result
    }
    pub fn drop_checkpoints(&self, dir: &str, id: &str) {
        if let Ok(refs) = self.git(
            dir,
            &[
                "for-each-ref",
                "--format=%(refname)",
                &format!("refs/switchboard/checkpoints/{id}/"),
            ],
        ) {
            for r in refs.lines() {
                let _ = self.git(dir, &["update-ref", "-d", r]);
            }
        }
    }
    fn upstream_name(&self, dir: &str) -> String {
        self.git(dir, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"])
            .ok()
            .filter(|r| r.starts_with("refs/remotes/origin/"))
            .unwrap_or_default()
    }
    pub fn upstream_ref(&self, dir: &str) -> String {
        let r = self.upstream_name(dir);
        if !r.is_empty() && self.verified(dir, &r) {
            r
        } else {
            String::new()
        }
    }
    fn verified(&self, dir: &str, r: &str) -> bool {
        self.git(
            dir,
            &["rev-parse", "--verify", "-q", &format!("{r}^{{commit}}")],
        )
        .is_ok()
    }
    pub fn bases(&self, dir: &str) -> Result<Bases> {
        let mut b = Bases {
            default: self
                .upstream_name(dir)
                .trim_start_matches("refs/remotes/")
                .into(),
            ..Default::default()
        };
        for r in self
            .git(
                dir,
                &[
                    "for-each-ref",
                    "--format=%(refname)",
                    "refs/heads",
                    "refs/remotes/origin",
                ],
            )?
            .lines()
        {
            if let Some(n) = r.strip_prefix("refs/heads/") {
                b.local.push(n.into())
            } else if let Some(n) = r.strip_prefix("refs/remotes/") {
                if n != b.default && n != "origin/HEAD" {
                    b.remote.push(n.into())
                }
            }
        }
        Ok(b)
    }
    fn start_point(&self, top: &str, base: &str) -> (String, String) {
        let chosen = !base.is_empty();
        let default = self.upstream_name(top);
        let base = if chosen {
            base
        } else {
            if default.is_empty() {
                return ("HEAD".into(), String::new());
            }
            default.trim_start_matches("refs/remotes/")
        };
        let Some(name) = base.strip_prefix("origin/") else {
            return (format!("refs/heads/{base}"), String::new());
        };
        if self.verified(top, &format!("refs/heads/{base}")) {
            return (format!("refs/heads/{base}"), String::new());
        }
        let r = format!("refs/remotes/origin/{name}");
        let cmd = Cmd {
            argv: vec![
                "git".into(),
                "-C".into(),
                top.into(),
                "fetch".into(),
                "--quiet".into(),
                "--no-tags".into(),
                "--no-recurse-submodules".into(),
                "origin".into(),
                format!("+refs/heads/{name}:{r}"),
            ],
            env: vec!["GIT_TERMINAL_PROMPT=0".into()],
            timeout: FETCH_TIMEOUT,
            ..Default::default()
        };
        let why = match self.runner.run(cmd) {
            Ok(o) if o.code == 0 => return (r, String::new()),
            Ok(o) => {
                let msg = String::from_utf8_lossy(&o.err)
                    .trim()
                    .lines()
                    .last()
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if msg.is_empty() {
                    format!("git fetch exited with status {}", o.code)
                } else {
                    msg
                }
            }
            Err(e) if is_deadline(&e) => "it timed out after 3s".into(),
            Err(e) => e.to_string(),
        };
        let (from, what) = if chosen && self.verified(top, &r) {
            (r, format!("the last fetched {base}"))
        } else {
            ("HEAD".into(), "local HEAD".into())
        };
        let sha = self
            .git(top, &["rev-parse", "--short", &from])
            .unwrap_or_default();
        let note=format!("Could not fetch {base} from origin ({why}). The worktree started from {what} at {sha} instead.");
        (from, note)
    }
    pub fn add_worktree(&self, dir: &str, home: &str, name: &str, base: &str) -> Result<Added> {
        let top = self.top(dir)?;
        let rel = self
            .git(dir, &["rev-parse", "--show-prefix"])
            .unwrap_or_default();
        let root = self.root(dir);
        let mut a = Added {
            path: join(
                home,
                &format!(
                    "{}-{name}",
                    Path::new(&root)
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                ),
            ),
            branch: format!("switchboard/{name}"),
            ..Default::default()
        };
        let (from, note) = self.start_point(&top, base);
        self.git(
            &top,
            &[
                "worktree",
                "add",
                "--no-track",
                "-b",
                &a.branch,
                &a.path,
                &from,
            ],
        )?;
        a.note = note;
        a.top = self.top(&a.path).unwrap_or_default();
        let sub = join(&a.path, &rel);
        if !rel.is_empty() && self.runner.stat(&sub).is_ok() {
            a.path = sub
        }
        Ok(a)
    }
    pub fn setup_worktree(&self, input: &SetupIn) -> SetupOut {
        let mut out = SetupOut::default();
        let mut errs = vec![];
        if !input.copy.is_empty() {
            let mut args = vec!["ls-files".to_owned(), "-o".into(), "-z".into(), "--".into()];
            args.extend(input.copy.iter().map(|g| format!(":(glob){g}")));
            match self.git(
                &input.repo,
                &args.iter().map(String::as_str).collect::<Vec<_>>(),
            ) {
                Err(e) => errs.push(format!("could not list files to copy: {e}")),
                Ok(list) => {
                    let mut failed = vec![];
                    for rel in list
                        .split('\0')
                        .filter(|s| !s.is_empty() && !s.ends_with('/'))
                    {
                        let dst = join(&input.top, rel);
                        if self
                            .runner
                            .mkdir(Path::new(&dst).parent().unwrap().to_str().unwrap())
                            .and_then(|_| self.runner.copy(&join(&input.repo, rel), &dst))
                            .is_err()
                        {
                            failed.push(rel.into())
                        }
                    }
                    if !failed.is_empty() {
                        errs.push(format!("could not copy {}", name_some(&failed, 5)))
                    }
                }
            }
        }
        if !input.command.is_empty() {
            let argv = if self.runner.is_windows() {
                vec!["cmd".into(), "/d".into(), "/c".into(), input.command.clone()]
            } else {
                vec!["sh".into(), "-c".into(), input.command.clone()]
            };
            match self.runner.run(Cmd {
                argv,
                dir: input.top.clone(),
                timeout: SETUP_TIMEOUT,
                ..Default::default()
            }) {
                Err(e) if is_deadline(&e) => errs.push(format!("{} ran longer than 30m0s", input.command)),
                Err(e) => errs.push(format!("{} could not run: {e}", input.command)),
                Ok(r) => {
                    out.tail = tail(
                        &format!(
                            "{}{}",
                            String::from_utf8_lossy(&r.out),
                            String::from_utf8_lossy(&r.err)
                        ),
                        20,
                    );
                    if r.code != 0 {
                        errs.push(format!("{} exited with status {}", input.command, r.code))
                    }
                }
            }
        }
        out.err = errs.join(". ");
        out.ignored = self
            .git(&input.top, &["status", "--porcelain", "--ignored"])
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.strip_prefix("!! ").map(String::from))
            .collect();
        out
    }
    pub fn worktree_top(&self, w: &Worktree) -> String {
        if w.worktree.is_empty() {
            String::new()
        } else {
            self.top(&w.cwd).unwrap_or(w.worktree.clone())
        }
    }
    fn checked_top(&self, w: &Worktree) -> Result<String> {
        if w.worktree.is_empty() {
            return Ok(String::new());
        }
        if let Err(e) = self.runner.stat(&w.worktree) {
            return if missing(&e) {
                Ok(String::new())
            } else {
                Err(e)
            };
        }
        match self.top(&w.cwd) {
            Ok(t) => Ok(t),
            Err(e) => match self.runner.stat(&w.cwd) {
                Err(s) if missing(&s) => Ok(w.worktree.clone()),
                _ => Err(e),
            },
        }
    }
    pub fn leftovers(&self, w: &Worktree) -> Result<String> {
        self.runner.reachable()?;
        let top = self.checked_top(w)?;
        if top.is_empty() {
            return Ok(String::new());
        }
        let st = self.git(&top, &["status", "--porcelain", "--ignored"])?;
        let mut changed = 0;
        let mut ignored = vec![];
        for l in st.lines() {
            if let Some(p) = l.strip_prefix("!! ") {
                if !w.ignored.iter().any(|s| s == p) {
                    ignored.push(p.into())
                }
            } else {
                changed += 1
            }
        }
        let mut parts = vec![];
        if changed > 0 {
            parts.push(counted(changed, "uncommitted change"))
        }
        if !ignored.is_empty() {
            parts.push(format!(
                "{} ({})",
                counted(ignored.len(), "git-ignored file"),
                name_some(&ignored, 5)
            ))
        }
        let base = self.git(&w.repo, &["rev-parse", "HEAD"])?;
        let neg = format!("^{base}");
        let n = self.git(
            &top,
            &["rev-list", "--count", "HEAD", &neg, "--not", "--remotes"],
        )?;
        let c = n.parse().unwrap_or(0);
        if c > 0 {
            let paths = self.git(
                &top,
                &[
                    "log",
                    "--format=",
                    "--name-only",
                    "--no-renames",
                    "HEAD",
                    &neg,
                    "--not",
                    "--remotes",
                ],
            );
            let landed = paths.is_ok_and(|ps| {
                ps.lines()
                    .filter(|p| !p.is_empty())
                    .all(|p| self.blob_at(&top, "HEAD", p) == self.blob_at(&top, &base, p))
            });
            if !landed {
                parts.push(format!(
                    "{} not merged into {} or pushed",
                    counted(c, "commit"),
                    Path::new(&w.repo)
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                ))
            }
        }
        Ok(parts.join(" and "))
    }
    pub fn blob_at(&self, top: &str, rev: &str, path: &str) -> String {
        self.git(
            top,
            &["rev-parse", "-q", "--verify", &format!("{rev}:{path}")],
        )
        .unwrap_or_default()
    }
    pub fn conflicts(&self, w: &Worktree) -> Result<Vec<String>> {
        self.runner.reachable()?;
        if w.repo.is_empty() {
            return Ok(vec![]);
        }
        let top = self.checked_top(w)?;
        if top.is_empty() {
            return Ok(vec![]);
        }
        let base = self.git(&w.repo, &["rev-parse", "HEAD"])?;
        let r = self.run(
            &top,
            &[],
            &[
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                &base,
                "HEAD",
            ],
            &[],
        )?;
        match r.code {
            0 => Ok(vec![]),
            1 => Ok(String::from_utf8_lossy(&r.out)
                .trim()
                .lines()
                .skip(1)
                .map(String::from)
                .collect()),
            _ => bail!("git merge-tree: exit status {}", r.code),
        }
    }
    pub fn remove_worktree(&self, w: &Worktree) -> Result<()> {
        let top = self.worktree_top(w);
        if top.is_empty() {
            return Ok(());
        }
        self.git(&w.repo, &["worktree", "remove", "--force", &top])?;
        if !w.branch.is_empty() {
            let _ = self.git(&w.repo, &["branch", "-D", &w.branch]);
        }
        Ok(())
    }
    pub fn files(&self, dir: &str) -> Vec<String> {
        if let Ok(out) = self.git(dir, &["ls-files", "-co", "--exclude-standard"]) {
            if out.is_empty() {
                return vec![];
            }
            return out.split('\n').map(String::from).collect();
        }
        if !self.runner.is_local() {
            return vec![];
        }
        let root = Path::new(dir);
        let mut files = Vec::new();
        walk_local_files(root, root, &mut files);
        files
    }
    pub fn policy(&self, dir: &str) -> Result<(String, Vec<u8>)> {
        let root = self.root(dir);
        if root.is_empty() {
            return Ok((root, vec![]));
        }
        let b = match self.runner.read_max(&join(&root, POLICY_FILE), 1 << 20) {
            Ok(b) => b,
            Err(e) if missing(&e) => vec![],
            Err(e) => return Err(e),
        };
        Ok((root, b))
    }
    pub fn bundle_file(&self, dir: &str, refs: &[String]) -> Result<String> {
        let tmp = self.runner.temp_file_prefixed("switchboard-bundle-")?;
        let mut args = vec!["bundle", "create", &tmp];
        args.extend(refs.iter().map(String::as_str));
        if let Err(e) = self.git(dir, &args) {
            let _ = self.runner.remove(&tmp);
            return Err(e);
        }
        Ok(tmp)
    }
    pub fn fetch_bundle_file(&self, dir: &str, path: &str, refs: &[String]) -> Result<()> {
        let mut args = vec!["fetch", "--no-tags", path];
        args.extend(refs.iter().map(String::as_str));
        self.git(dir, &args)?;
        Ok(())
    }
}

fn walk_local_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    if out.len() >= 5000 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= 5000 {
            return;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if ft.is_dir() {
            if name_str.starts_with('.') || name_str == "node_modules" {
                continue;
            }
            walk_local_files(root, &path, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().into_owned());
        }
    }
}

impl<R: Runner> Ops for Direct<R> {
    fn git_cmd(&self, dir: &str, env: &[String], args: &[&str]) -> Result<String> {
        self.git_env(dir, env, args, true)
    }
    fn root(&self, dir: &str) -> String {
        Direct::root(self, dir)
    }
    fn top(&self, dir: &str) -> Result<String> {
        Direct::top(self, dir)
    }
    fn branch(&self, dir: &str) -> Result<String> {
        Direct::branch(self, dir)
    }
    fn upstream_ref(&self, dir: &str) -> String {
        Direct::upstream_ref(self, dir)
    }
    fn add_worktree(&self, dir: &str, home: &str, name: &str, base: &str) -> Result<Added> {
        Direct::add_worktree(self, dir, home, name, base)
    }
    fn bases(&self, dir: &str) -> Result<Bases> {
        Direct::bases(self, dir)
    }
    fn setup_worktree(&self, input: &SetupIn) -> SetupOut {
        Direct::setup_worktree(self, input)
    }
    fn leftovers(&self, w: &Worktree) -> Result<String> {
        Direct::leftovers(self, w)
    }
    fn conflicts(&self, w: &Worktree) -> Result<Vec<String>> {
        Direct::conflicts(self, w)
    }
    fn remove_worktree(&self, w: &Worktree) -> Result<()> {
        Direct::remove_worktree(self, w)
    }
    fn checkpoint(&self, dir: &str, r: &str) -> Result<String> {
        Direct::checkpoint(self, dir, r)
    }
    fn restore(&self, dir: &str, sha: &str) -> Result<()> {
        Direct::restore(self, dir, sha)
    }
    fn drop_checkpoints(&self, dir: &str, id: &str) {
        Direct::drop_checkpoints(self, dir, id)
    }
    fn changes(&self, dir: &str, checkpoints: &[String], max: usize) -> Result<Patch> {
        Direct::changes(self, dir, checkpoints, max)
    }
    fn show(&self, top: &str, spec: &str) -> Result<String> {
        Direct::show(self, top, spec)
    }
    fn work(&self, input: &WorkIn) -> WorkOut {
        Direct::work(self, input)
    }
    fn hash_edits(&self, cwd: &str, paths: &[String]) -> std::collections::BTreeMap<String, String> {
        Direct::hash_edits(self, cwd, paths)
    }
    fn files(&self, dir: &str) -> Vec<String> {
        Direct::files(self, dir)
    }
    fn policy(&self, dir: &str) -> Result<(String, Vec<u8>)> {
        Direct::policy(self, dir)
    }
    fn bundle_file(&self, dir: &str, refs: &[String]) -> Result<String> {
        Direct::bundle_file(self, dir, refs)
    }
    fn fetch_bundle_file(&self, dir: &str, path: &str, refs: &[String]) -> Result<()> {
        Direct::fetch_bundle_file(self, dir, path, refs)
    }
}
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}
pub fn real_path(p: &Path) -> PathBuf {
    let mut dir = p;
    let mut rest = PathBuf::new();
    loop {
        if let Ok(r) = dir.canonicalize() {
            return r.join(rest);
        }
        let Some(parent) = dir.parent() else {
            return p.into();
        };
        if let Some(n) = dir.file_name() {
            rest = Path::new(n).join(rest)
        }
        dir = parent;
    }
}
fn clean_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..")
                }
            }
            _ => out.push(c.as_os_str()),
        }
    }
    out
}
pub fn diff_paths(top: &str, cwd: &str, p: &str, real: impl Fn(&Path) -> PathBuf) -> Vec<String> {
    let mut out = vec![];
    let absolute = Path::new(p).is_absolute();
    let abs = if absolute {
        PathBuf::from(p)
    } else {
        Path::new(cwd).join(p)
    };
    if let Ok(r) = real(&clean_path(&abs)).strip_prefix(real(Path::new(top))) {
        let r = r.to_string_lossy();
        if !r.starts_with("..") {
            out.push(if r.is_empty() {
                ".".into()
            } else {
                r.replace('\\', "/")
            })
        }
    }
    if !absolute {
        out.push(
            clean_path(Path::new(p))
                .to_string_lossy()
                .replace('\\', "/"),
        )
    }
    out
}
impl<R: Runner> Direct<R> {
    pub fn repo_path(&self, top: &str, cwd: &str, p: &str) -> String {
        diff_paths(top, cwd, p, |p| {
            if self.runner.is_local() {
                real_path(p)
            } else {
                clean_path(p)
            }
        })
        .into_iter()
        .next()
        .unwrap_or_default()
    }
}
