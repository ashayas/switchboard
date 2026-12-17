//! Repository operations (`RepoOps`) and local git-CLI default implementation (`DirectRepo`),
//! matching Go `switchboard/repo` RPC JSON shapes and semantics.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use sb_hosts::{Cmd, CmdResult, Ctx, Host, HostError, HostResult, State};

use crate::gojson::{self, b64, duration_ns, is_false, is_zero_duration, null_string, null_vec};

pub const POLICY_FILE: &str = ".switchboard.json";
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(3);
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub const REMOTE_GIT_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub const LINE_CLIP: usize = 4096;
pub const ERR_SLOW_DIFF: &str = "git diff took longer than a minute";

/// Go `repo.CheckpointRef(id, n)`.
pub fn checkpoint_ref(id: &str, n: usize) -> String {
    format!("refs/switchboard/checkpoints/{id}/{n}")
}

/// Go `repo.FirstCheckpoint`.
pub fn first_checkpoint(checkpoints: &[String]) -> &str {
    checkpoints
        .iter()
        .find(|s| !s.is_empty())
        .map(String::as_str)
        .unwrap_or("")
}

/// Go `repo.Worktree`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    #[serde(rename = "Cwd", default, deserialize_with = "null_string::deserialize")]
    pub cwd: String,
    #[serde(rename = "Repo", default, deserialize_with = "null_string::deserialize")]
    pub repo: String,
    #[serde(rename = "Worktree", default, deserialize_with = "null_string::deserialize")]
    pub worktree: String,
    #[serde(rename = "Branch", default, deserialize_with = "null_string::deserialize")]
    pub branch: String,
    #[serde(rename = "Ignored", default, skip_serializing_if = "Vec::is_empty", deserialize_with = "null_vec::deserialize")]
    pub ignored: Vec<String>,
}

/// Go `repo.Added`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Added {
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub path: String,
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub branch: String,
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub top: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub note: String,
}

/// Go `repo.Bases`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bases {
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub default: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "null_vec::deserialize")]
    pub local: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "null_vec::deserialize")]
    pub remote: Vec<String>,
}

/// Go `repo.SetupIn`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupIn {
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub repo: String,
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub top: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "null_vec::deserialize")]
    pub copy: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub command: String,
}

/// Go `repo.SetupOut`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupOut {
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "null_vec::deserialize")]
    pub ignored: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub err: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub tail: String,
}

/// Go `repo.Patch`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Patch {
    #[serde(rename = "noGit", default, skip_serializing_if = "is_false")]
    pub no_git: bool,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub top: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub base: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub from: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub tree: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "b64")]
    pub text: Vec<u8>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut: bool,
    #[serde(default, skip_serializing_if = "is_zero_duration", with = "duration_ns")]
    pub took: Duration,
}

/// Go `repo.WorkIn`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkIn {
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub cwd: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub repo: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub worktree: String,
    #[serde(rename = "workBranch", default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub work_branch: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "null_vec::deserialize")]
    pub ignored: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "null_vec::deserialize")]
    pub checkpoints: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "null_map")]
    pub touched: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "null_vec::deserialize")]
    pub edited: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "null_vec::deserialize")]
    pub others: Vec<BTreeMap<String, String>>,
}

/// Go `repo.FileWork`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWork {
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub path: String,
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub status: String,
}

/// Go `repo.WorkOut`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOut {
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub folder: String,
    #[serde(default, deserialize_with = "null_vec::deserialize")]
    pub files: Vec<FileWork>,
    #[serde(default)]
    pub merged: bool,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub left: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "null_vec::deserialize")]
    pub conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub err: String,
}

fn null_map<'de, D>(d: D) -> Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<BTreeMap<String, String>>::deserialize(d)?.unwrap_or_default())
}

/// Clean repository operations trait mirroring Go `repo.Ops`.
pub trait RepoOps: Send + Sync {
    fn git(&self, dir: &str, env: &[String], args: &[String]) -> HostResult<String>;
    fn root(&self, dir: &str) -> String;
    fn top(&self, dir: &str) -> HostResult<String>;
    fn branch(&self, dir: &str) -> HostResult<String>;
    fn upstream_ref(&self, dir: &str) -> String;
    fn add_worktree(&self, dir: &str, home: &str, name: &str, base: &str) -> HostResult<Added>;
    fn bases(&self, dir: &str) -> HostResult<Bases>;
    fn setup_worktree(&self, input: SetupIn) -> SetupOut;
    fn leftovers(&self, w: Worktree) -> HostResult<String>;
    fn conflicts(&self, w: Worktree) -> HostResult<Vec<String>>;
    fn remove_worktree(&self, w: Worktree) -> HostResult<()>;
    fn checkpoint(&self, dir: &str, git_ref: &str) -> HostResult<String>;
    fn restore(&self, dir: &str, sha: &str) -> HostResult<()>;
    fn drop_checkpoints(&self, dir: &str, id: &str);
    fn changes(&self, dir: &str, checkpoints: &[String], max: i64) -> HostResult<Patch>;
    fn show(&self, top: &str, spec: &str) -> HostResult<String>;
    fn work(&self, input: WorkIn) -> WorkOut;
    fn hash_edits(&self, cwd: &str, paths: &[String]) -> BTreeMap<String, String>;
    fn files(&self, dir: &str) -> Vec<String>;
    fn policy(&self, dir: &str) -> HostResult<(String, Vec<u8>)>;
    fn bundle_file(&self, dir: &str, refs: &[String]) -> HostResult<String>;
    fn fetch_bundle_file(&self, dir: &str, path: &str, refspecs: &[String]) -> HostResult<()>;
}

/// Local/direct git-CLI implementation of [`RepoOps`] over any [`Host`] (Go `repo.Direct`).
pub struct DirectRepo<'a> {
    pub host: &'a dyn Host,
}

impl<'a> DirectRepo<'a> {
    pub fn new(host: &'a dyn Host) -> Self {
        Self { host }
    }

    fn run_git(
        &self,
        dir: &str,
        env: &[String],
        timeout: Duration,
        args: &[&str],
    ) -> HostResult<CmdResult> {
        let mut argv = Vec::with_capacity(args.len() + 3);
        argv.push("git".into());
        argv.push("-C".into());
        argv.push(dir.into());
        for a in args {
            argv.push((*a).into());
        }
        let timeout = if timeout.is_zero() && !self.host.is_local() {
            REMOTE_GIT_TIMEOUT
        } else {
            timeout
        };
        self.host.run(
            &Ctx::background(),
            Cmd {
                argv,
                dir: String::new(),
                env: env.to_vec(),
                stdin: Vec::new(),
                timeout,
                max: 0,
            },
        )
    }

    fn git_s(&self, dir: &str, env: &[String], args: &[&str]) -> HostResult<String> {
        let sub = args.first().copied().unwrap_or("");
        let r = self
            .run_git(dir, env, Duration::ZERO, args)
            .map_err(|e| HostError::Other(format!("git {sub}: {e}")))?;
        if r.code != 0 {
            let msg = String::from_utf8_lossy(&r.err).trim().to_string();
            let msg = if msg.is_empty() {
                format!("exit status {}", r.code)
            } else {
                msg
            };
            return Err(HostError::Other(format!("git {sub}: {msg}")));
        }
        if r.cut {
            return Err(HostError::Other(format!(
                "git {sub}: its output is larger than Switchboard reads"
            )));
        }
        Ok(String::from_utf8_lossy(&r.out).trim().to_string())
    }

    fn raw(&self, dir: &str, args: &[&str]) -> HostResult<String> {
        let sub = args.first().copied().unwrap_or("");
        let r = self
            .run_git(dir, &[], Duration::ZERO, args)
            .map_err(|e| HostError::Other(format!("git {sub}: {e}")))?;
        if r.code != 0 {
            return Err(HostError::Other(format!(
                "git {sub}: exit status {}",
                r.code
            )));
        }
        if r.cut {
            return Err(HostError::Other(format!(
                "git {sub}: its output is larger than Switchboard reads"
            )));
        }
        Ok(String::from_utf8_lossy(&r.out).into_owned())
    }

    fn upstream_name(&self, dir: &str) -> String {
        match self.git_s(dir, &[], &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"]) {
            Ok(r) if r.starts_with("refs/remotes/origin/") => r,
            _ => String::new(),
        }
    }

    fn verified(&self, dir: &str, git_ref: &str) -> bool {
        let spec = format!("{git_ref}^{{commit}}");
        self.git_s(dir, &[], &["rev-parse", "--verify", "-q", &spec])
            .is_ok()
    }

    fn fetch_origin(&self, top: &str, branch: &str, git_ref: &str) -> String {
        let refspec = format!("+refs/heads/{branch}:{git_ref}");
        let env = vec!["GIT_TERMINAL_PROMPT=0".to_string()];
        match self.run_git(
            top,
            &env,
            FETCH_TIMEOUT,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "origin",
                &refspec,
            ],
        ) {
            Err(HostError::DeadlineExceeded) => {
                format!("it timed out after {}s", FETCH_TIMEOUT.as_secs())
            }
            Err(e) => e.to_string(),
            Ok(r) if r.code != 0 => {
                let err_s = String::from_utf8_lossy(&r.err);
                let last = err_s.trim().lines().last().unwrap_or("").trim();
                if !last.is_empty() {
                    last.to_string()
                } else {
                    format!("git fetch exited with status {}", r.code)
                }
            }
            Ok(_) => String::new(),
        }
    }

    fn start_point(&self, top: &str, base: &str) -> (String, String) {
        let chosen = !base.is_empty();
        let base_owned: String;
        let base_ref = if !chosen {
            let r = self.upstream_name(top);
            if r.is_empty() {
                return ("HEAD".into(), String::new());
            }
            base_owned = r.strip_prefix("refs/remotes/").unwrap_or(&r).to_string();
            base_owned.as_str()
        } else {
            base
        };
        let Some(name) = base_ref.strip_prefix("origin/") else {
            return (format!("refs/heads/{base_ref}"), String::new());
        };
        if self.verified(top, &format!("refs/heads/{base_ref}")) {
            return (format!("refs/heads/{base_ref}"), String::new());
        }
        let git_ref = format!("refs/remotes/origin/{name}");
        let why = self.fetch_origin(top, name, &git_ref);
        if why.is_empty() {
            return (git_ref, String::new());
        }
        let (from, what) = if chosen && self.verified(top, &git_ref) {
            (git_ref, format!("the last fetched {base_ref}"))
        } else {
            ("HEAD".into(), "local HEAD".into())
        };
        let sha = self
            .git_s(top, &[], &["rev-parse", "--short", &from])
            .unwrap_or_default();
        let note = format!(
            "Could not fetch {base_ref} from origin ({why}). The worktree started from {what} at {sha} instead."
        );
        (from, note)
    }

    fn snapshot_tree(&self, dir: &str) -> HostResult<String> {
        let ctx = Ctx::background();
        let tmp = self.host.temp_file(&ctx, "switchboard-index-")?;
        let mut seeded = false;
        if let Ok(idx) = self.git_s(
            dir,
            &[],
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        ) {
            seeded = self.host.copy_file(&ctx, &idx, &tmp).is_ok();
        }
        if !seeded {
            let _ = self.host.remove(&ctx, &tmp);
        }
        let env = vec![format!("GIT_INDEX_FILE={tmp}")];
        let res = self
            .git_s(dir, &env, &["add", "-A", "."])
            .and_then(|_| self.git_s(dir, &env, &["write-tree"]));
        let _ = self.host.remove(&ctx, &tmp);
        res
    }

    fn reachable(&self) -> HostResult<()> {
        if self.host.state() == State::Unreachable {
            return Err(HostError::Offline);
        }
        Ok(())
    }

    fn present(&self, p: &str) -> HostResult<bool> {
        match self.host.stat(&Ctx::background(), p) {
            Ok(_) => Ok(true),
            Err(HostError::NotExist(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn checked_top(&self, w: &Worktree) -> HostResult<String> {
        if w.worktree.is_empty() {
            return Ok(String::new());
        }
        if !self.present(&w.worktree)? {
            return Ok(String::new());
        }
        match self.git_s(&w.cwd, &[], &["rev-parse", "--show-toplevel"]) {
            Ok(t) => Ok(t),
            Err(e) => {
                if matches!(self.present(&w.cwd), Ok(false)) {
                    Ok(w.worktree.clone())
                } else {
                    Err(e)
                }
            }
        }
    }

    fn blob_at(&self, top: &str, rev: &str, path: &str) -> String {
        let spec = format!("{rev}:{path}");
        self.git_s(top, &[], &["rev-parse", "-q", "--verify", &spec])
            .unwrap_or_default()
    }

    fn landed_in(&self, top: &str, base: &str, ahead: &[&str]) -> bool {
        let mut args = vec!["log", "--format=", "--name-only", "--no-renames"];
        args.extend_from_slice(ahead);
        let Ok(out) = self.git_s(top, &[], &args) else {
            return false;
        };
        for p in out.split('\n') {
            if !p.is_empty() && self.blob_at(top, "HEAD", p) != self.blob_at(top, base, p) {
                return false;
            }
        }
        true
    }

    fn git_lines(&self, dir: &str, stdin: &str, args: &[&str]) -> Option<Vec<String>> {
        let mut argv = vec!["git".to_string(), "-C".to_string(), dir.to_string()];
        argv.extend(args.iter().map(|s| (*s).to_string()));
        let timeout = if !self.host.is_local() {
            REMOTE_GIT_TIMEOUT
        } else {
            Duration::ZERO
        };
        let r = self
            .host
            .run(
                &Ctx::background(),
                Cmd {
                    argv,
                    dir: String::new(),
                    env: Vec::new(),
                    stdin: stdin.as_bytes().to_vec(),
                    timeout,
                    max: 0,
                },
            )
            .ok()?;
        if r.code != 0 || r.cut {
            return None;
        }
        let s = String::from_utf8_lossy(&r.out);
        let trimmed = s.strip_suffix('\n').unwrap_or(&s);
        Some(trimmed.split('\n').map(String::from).collect())
    }

    fn work_blobs(&self, top: &str, paths: &[String]) -> BTreeMap<String, String> {
        let ctx = Ctx::background();
        let mut files = Vec::new();
        for p in paths {
            let full = Path::new(top).join(p);
            if let Ok(st) = self.host.stat(&ctx, &full.to_string_lossy()) {
                if !st.dir {
                    files.push(p.clone());
                }
            }
        }
        let mut blobs = BTreeMap::new();
        if files.is_empty() {
            return blobs;
        }
        let stdin = format!("{}\n", files.join("\n"));
        if let Some(lines) = self.git_lines(top, &stdin, &["hash-object", "--stdin-paths"]) {
            if lines.len() == files.len() {
                for (p, sha) in files.into_iter().zip(lines) {
                    blobs.insert(p, sha);
                }
            }
        }
        blobs
    }

    fn blobs_at(&self, top: &str, rev: &str, paths: &[String]) -> BTreeMap<String, String> {
        let mut blobs = BTreeMap::new();
        if paths.is_empty() {
            return blobs;
        }
        let mut stdin = String::new();
        for p in paths {
            stdin.push_str(rev);
            stdin.push(':');
            stdin.push_str(p);
            stdin.push('\n');
        }
        if let Some(lines) =
            self.git_lines(top, &stdin, &["cat-file", "--batch-check=%(objectname)"])
        {
            if lines.len() == paths.len() {
                for (p, line) in paths.iter().zip(lines) {
                    if !line.contains(' ') {
                        blobs.insert(p.clone(), line);
                    }
                }
            }
        }
        blobs
    }

    fn committed_since(&self, top: &str, base: &str, path: &str, blob: &str) -> bool {
        if base.is_empty() {
            return false;
        }
        let range = format!("{base}..HEAD");
        let Ok(out) = self.git_s(top, &[], &["log", "--format=%H", &range, "--", path]) else {
            return false;
        };
        if out.is_empty() {
            return false;
        }
        for c in out.split('\n') {
            if self.blob_at(top, c, path) == blob {
                return true;
            }
        }
        false
    }

    fn change_base(&self, top: &str, checkpoints: &[String]) -> String {
        let sha = first_checkpoint(checkpoints);
        if sha.is_empty() {
            return String::new();
        }
        let spec = format!("{sha}^{{commit}}");
        if self.git_s(top, &[], &["cat-file", "-e", &spec]).is_err() {
            return String::new();
        }
        let tree = self.with_upstream(top, sha);
        if !tree.is_empty() {
            return tree;
        }
        format!("{sha}^{{tree}}")
    }

    fn with_upstream(&self, top: &str, cp: &str) -> String {
        let up = self.upstream_ref(top);
        if up.is_empty() {
            return String::new();
        }
        let Ok(from) = self.git_s(top, &[], &["merge-base", cp, &up]) else {
            return String::new();
        };
        let Ok(now) = self.git_s(top, &[], &["merge-base", "HEAD", &up]) else {
            return String::new();
        };
        if now == from {
            return String::new();
        }
        let mut tree = cp.to_string();
        let mut applied = false;
        for (a, b) in self.upstream_segments(top, &up, &from, &now) {
            if a == b {
                continue;
            }
            let mb = format!("--merge-base={a}");
            let Ok(out) = self.git_s(top, &[], &["merge-tree", "--write-tree", &mb, &tree, &b])
            else {
                return String::new();
            };
            tree = out.split('\n').next().unwrap_or("").to_string();
            applied = true;
        }
        if applied {
            tree
        } else {
            String::new()
        }
    }

    fn upstream_segments(&self, top: &str, up: &str, from: &str, now: &str) -> Vec<(String, String)> {
        let ancestor = |a: &str, b: &str| {
            self.git_s(top, &[], &["merge-base", "--is-ancestor", a, b])
                .is_ok()
        };
        let mut pushes: Vec<(String, String)> = Vec::new();
        let log_key = format!("logs/{up}");
        if let Ok(path) = self.git_s(
            top,
            &[],
            &["rev-parse", "--path-format=absolute", "--git-path", &log_key],
        ) {
            if let Ok(b) = self.host.read_file(&Ctx::background(), &path, 0) {
                let s = String::from_utf8_lossy(&b);
                let lines: Vec<&str> = s.trim().split('\n').collect();
                let start = lines.len().saturating_sub(100);
                for &line in lines[start..].iter().rev() {
                    let (head, msg) = line.split_once('\t').unwrap_or((line, ""));
                    let f: Vec<&str> = head.split_whitespace().collect();
                    if f.len() < 2 || ancestor(f[1], from) {
                        break;
                    }
                    if msg != "update by push" {
                        continue;
                    }
                    let old = if f[0].trim_matches('0').is_empty() {
                        from.to_string()
                    } else {
                        f[0].to_string()
                    };
                    pushes.push((old, f[1].to_string()));
                }
            }
        }
        let mut segs = Vec::new();
        let mut at = from.to_string();
        for (p0, p1) in pushes.into_iter().rev() {
            if ancestor(&at, &p0) && ancestor(&p0, &p1) && ancestor(&p1, now) {
                segs.push((at, p0));
                at = p1;
            }
        }
        segs.push((at, now.to_string()));
        segs
    }

    fn real_path_best(&self, p: &str) -> PathBuf {
        if !self.host.is_local() {
            return clean_path(Path::new(p));
        }
        real_path_prefix(Path::new(p))
    }

    fn repo_path(&self, top: &str, cwd: &str, p: &str) -> String {
        let real_top = self.real_path_best(top);
        let rel_of = |abs: &Path| -> Option<String> {
            let real_abs = self.real_path_best(&abs.to_string_lossy());
            let r = real_abs.strip_prefix(&real_top).ok()?;
            Some(to_slash(r))
        };
        if Path::new(p).is_absolute() {
            rel_of(Path::new(p)).unwrap_or_default()
        } else {
            let joined = Path::new(cwd).join(p);
            rel_of(&joined).unwrap_or_else(|| to_slash(&clean_path(Path::new(p))))
        }
    }

    fn shell_edits(
        &self,
        top: &str,
        base: &str,
        others: &[BTreeMap<String, String>],
    ) -> Vec<String> {
        let Ok(tree) = self.snapshot_tree(top) else {
            return Vec::new();
        };
        let Ok(out) = self.git_s(top, &[], &["diff", "--name-only", "--no-renames", base, &tree])
        else {
            return Vec::new();
        };
        if out.is_empty() {
            return Vec::new();
        }
        out.split('\n')
            .filter(|p| !p.is_empty() && !others.iter().any(|m| m.contains_key(*p)))
            .map(String::from)
            .collect()
    }

    fn copy_into(&self, input: &SetupIn) -> HostResult<()> {
        if input.copy.is_empty() {
            return Ok(());
        }
        let mut args = vec!["ls-files".into(), "-o".into(), "-z".into(), "--".into()];
        for g in &input.copy {
            args.push(format!(":(glob){g}"));
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let list = self
            .git_s(&input.repo, &[], &arg_refs)
            .map_err(|e| HostError::Other(format!("could not list files to copy: {e}")))?;
        let ctx = Ctx::background();
        let mut failed = Vec::new();
        for rel in list.split('\0') {
            if rel.is_empty() || rel.ends_with('/') {
                continue;
            }
            let dst = Path::new(&input.top).join(rel);
            if let Some(parent) = dst.parent() {
                if self
                    .host
                    .mkdir_all(&ctx, &parent.to_string_lossy(), 0o755)
                    .is_err()
                {
                    failed.push(rel.to_string());
                    continue;
                }
            }
            let src = Path::new(&input.repo).join(rel);
            if self
                .host
                .copy_file(&ctx, &src.to_string_lossy(), &dst.to_string_lossy())
                .is_err()
            {
                failed.push(rel.to_string());
            }
        }
        if !failed.is_empty() {
            return Err(HostError::Other(format!(
                "could not copy {}",
                name_some(&failed, 5)
            )));
        }
        Ok(())
    }

    fn run_setup(&self, top: &str, command: &str) -> (String, String) {
        let ctx = Ctx::background();
        let is_win = self
            .host
            .info(&ctx)
            .map(|i| i.os == "windows")
            .unwrap_or(false);
        let argv = if is_win {
            vec!["cmd".into(), "/d".into(), "/c".into(), command.into()]
        } else {
            vec!["sh".into(), "-c".into(), command.into()]
        };
        let res = self.host.run(
            &ctx,
            Cmd {
                argv,
                dir: top.into(),
                env: Vec::new(),
                stdin: Vec::new(),
                timeout: SETUP_TIMEOUT,
                max: 0,
            },
        );
        match res {
            Err(HostError::DeadlineExceeded) => (
                format!("{command} ran longer than 30m0s"),
                String::new(),
            ),
            Err(e) => (format!("{command} could not run: {e}"), String::new()),
            Ok(r) => {
                let mut combined = String::from_utf8_lossy(&r.out).into_owned();
                combined.push_str(&String::from_utf8_lossy(&r.err));
                let tail = tail_lines(&combined, 20);
                if r.code != 0 {
                    (format!("{command} exited with status {}", r.code), tail)
                } else {
                    (String::new(), tail)
                }
            }
        }
    }

    fn ignored_now(&self, top: &str) -> Vec<String> {
        let Ok(st) = self.git_s(top, &[], &["status", "--porcelain", "--ignored"]) else {
            return Vec::new();
        };
        st.split('\n')
            .filter_map(|line| line.strip_prefix("!! ").map(String::from))
            .collect()
    }
}

impl RepoOps for DirectRepo<'_> {
    fn git(&self, dir: &str, env: &[String], args: &[String]) -> HostResult<String> {
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.git_s(dir, env, &arg_refs)
    }

    fn root(&self, dir: &str) -> String {
        let Ok(common) = self.git_s(
            dir,
            &[],
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ) else {
            return String::new();
        };
        let p = Path::new(&common);
        if p.file_name().and_then(|s| s.to_str()) == Some(".git") {
            return p
                .parent()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        self.git_s(dir, &[], &["rev-parse", "--show-toplevel"])
            .unwrap_or_default()
    }

    fn top(&self, dir: &str) -> HostResult<String> {
        self.git_s(dir, &[], &["rev-parse", "--show-toplevel"])
    }

    fn branch(&self, dir: &str) -> HostResult<String> {
        let r = self.run_git(dir, &[], Duration::ZERO, &["branch", "--show-current"])?;
        if r.code != 0 {
            return Err(HostError::Other(format!(
                "git branch: exit status {}",
                r.code
            )));
        }
        Ok(String::from_utf8_lossy(&r.out).trim().to_string())
    }

    fn upstream_ref(&self, dir: &str) -> String {
        let r = self.upstream_name(dir);
        if r.is_empty() {
            return String::new();
        }
        if self.verified(dir, &r) {
            r
        } else {
            String::new()
        }
    }

    fn add_worktree(&self, dir: &str, home: &str, name: &str, base: &str) -> HostResult<Added> {
        let top = self.git_s(dir, &[], &["rev-parse", "--show-toplevel"])?;
        let rel = self
            .git_s(dir, &[], &["rev-parse", "--show-prefix"])
            .unwrap_or_default();
        let root = self.root(dir);
        let root_base = Path::new(&root)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("repo");
        let mut added = Added {
            path: Path::new(home)
                .join(format!("{root_base}-{name}"))
                .to_string_lossy()
                .into_owned(),
            branch: format!("switchboard/{name}"),
            top: String::new(),
            note: String::new(),
        };
        let (from, note) = self.start_point(&top, base);
        self.git_s(
            &top,
            &[],
            &[
                "worktree",
                "add",
                "--no-track",
                "-b",
                &added.branch,
                &added.path,
                &from,
            ],
        )?;
        added.note = note;
        added.top = self
            .git_s(&added.path, &[], &["rev-parse", "--show-toplevel"])
            .unwrap_or_default();
        if !rel.is_empty() {
            let sub = Path::new(&added.path).join(&rel);
            let sub_s = sub.to_string_lossy().into_owned();
            if self.host.stat(&Ctx::background(), &sub_s).is_ok() {
                added.path = sub_s;
            }
        }
        Ok(added)
    }

    fn bases(&self, dir: &str) -> HostResult<Bases> {
        let mut b = Bases::default();
        let up = self.upstream_name(dir);
        if !up.is_empty() {
            b.default = up.strip_prefix("refs/remotes/").unwrap_or(&up).to_string();
        }
        let out = self.git_s(
            dir,
            &[],
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads",
                "refs/remotes/origin",
            ],
        )?;
        for git_ref in out.split('\n') {
            if let Some(name) = git_ref.strip_prefix("refs/heads/") {
                b.local.push(name.to_string());
            } else if let Some(name) = git_ref.strip_prefix("refs/remotes/") {
                if name != b.default && name != "origin/HEAD" {
                    b.remote.push(name.to_string());
                }
            }
        }
        Ok(b)
    }

    fn setup_worktree(&self, input: SetupIn) -> SetupOut {
        let mut out = SetupOut::default();
        let mut errs = Vec::new();
        if let Err(e) = self.copy_into(&input) {
            errs.push(e.to_string());
        }
        if !input.command.is_empty() {
            let (why, tail) = self.run_setup(&input.top, &input.command);
            if !why.is_empty() {
                errs.push(why);
            }
            out.tail = tail;
        }
        out.err = errs.join(". ");
        out.ignored = self.ignored_now(&input.top);
        out
    }

    fn leftovers(&self, w: Worktree) -> HostResult<String> {
        self.reachable()?;
        let top = self.checked_top(&w)?;
        if top.is_empty() {
            return Ok(String::new());
        }
        let mut parts = Vec::new();
        let st = self.git_s(&top, &[], &["status", "--porcelain", "--ignored"])?;
        if !st.is_empty() {
            let mut changed = 0usize;
            let mut ignored = Vec::new();
            for line in st.split('\n') {
                if let Some(name) = line.strip_prefix("!! ") {
                    if !w.ignored.iter().any(|x| x == name) {
                        ignored.push(name.to_string());
                    }
                } else {
                    changed += 1;
                }
            }
            if changed > 0 {
                parts.push(counted(changed, "uncommitted change"));
            }
            if !ignored.is_empty() {
                parts.push(format!(
                    "{} ({})",
                    counted(ignored.len(), "git-ignored file"),
                    name_some(&ignored, 5)
                ));
            }
        }
        let base = self.git_s(&w.repo, &[], &["rev-parse", "HEAD"])?;
        let not_base = format!("^{base}");
        let ahead = ["HEAD", &not_base, "--not", "--remotes"];
        let mut rl = vec!["rev-list", "--count"];
        rl.extend_from_slice(&ahead);
        let n = self.git_s(&top, &[], &rl)?;
        let c: usize = n.parse().unwrap_or(0);
        if c > 0 && !self.landed_in(&top, &base, &ahead) {
            let repo_name = Path::new(&w.repo)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&w.repo);
            parts.push(format!(
                "{} not merged into {repo_name} or pushed",
                counted(c, "commit")
            ));
        }
        Ok(parts.join(" and "))
    }

    fn conflicts(&self, w: Worktree) -> HostResult<Vec<String>> {
        self.reachable()?;
        if w.repo.is_empty() {
            return Ok(Vec::new());
        }
        let top = self.checked_top(&w)?;
        if top.is_empty() {
            return Ok(Vec::new());
        }
        let base = self.git_s(&w.repo, &[], &["rev-parse", "HEAD"])?;
        let r = self
            .run_git(
                &top,
                &[],
                Duration::ZERO,
                &[
                    "merge-tree",
                    "--write-tree",
                    "--name-only",
                    "--no-messages",
                    &base,
                    "HEAD",
                ],
            )
            .map_err(|e| HostError::Other(format!("git merge-tree: {e}")))?;
        match r.code {
            0 => Ok(Vec::new()),
            1 => {
                let s = String::from_utf8_lossy(&r.out);
                let lines: Vec<String> = s.trim().split('\n').skip(1).map(String::from).collect();
                Ok(lines)
            }
            code => Err(HostError::Other(format!(
                "git merge-tree: exit status {code}"
            ))),
        }
    }

    fn remove_worktree(&self, w: Worktree) -> HostResult<()> {
        if w.worktree.is_empty() {
            return Ok(());
        }
        let top = self
            .git_s(&w.cwd, &[], &["rev-parse", "--show-toplevel"])
            .unwrap_or_else(|_| w.worktree.clone());
        if top.is_empty() {
            return Ok(());
        }
        self.git_s(&w.repo, &[], &["worktree", "remove", "--force", &top])?;
        if !w.branch.is_empty() {
            let _ = self.git_s(&w.repo, &[], &["branch", "-D", &w.branch]);
        }
        Ok(())
    }

    fn checkpoint(&self, dir: &str, git_ref: &str) -> HostResult<String> {
        let top = self.git_s(dir, &[], &["rev-parse", "--show-toplevel"])?;
        let tree = self.snapshot_tree(&top)?;
        let mut args = vec!["commit-tree", &tree, "-m", "switchboard checkpoint"];
        let head = self
            .git_s(&top, &[], &["rev-parse", "--verify", "-q", "HEAD"])
            .unwrap_or_default();
        if !head.is_empty() {
            args.push("-p");
            args.push(&head);
        }
        let env = vec![
            "GIT_AUTHOR_NAME=switchboard".into(),
            "GIT_AUTHOR_EMAIL=switchboard@localhost".into(),
            "GIT_COMMITTER_NAME=switchboard".into(),
            "GIT_COMMITTER_EMAIL=switchboard@localhost".into(),
        ];
        let sha = self.git_s(&top, &env, &args)?;
        self.git_s(&top, &[], &["update-ref", git_ref, &sha])?;
        Ok(sha)
    }

    fn restore(&self, dir: &str, sha: &str) -> HostResult<()> {
        let ctx = Ctx::background();
        let top = self.git_s(dir, &[], &["rev-parse", "--show-toplevel"])?;
        let now = self.snapshot_tree(&top)?;
        let tree_spec = format!("{sha}^{{tree}}");
        let added = self.git_s(
            &top,
            &[],
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "--diff-filter=A",
                &tree_spec,
                &now,
            ],
        )?;
        let tmp = self.host.temp_file(&ctx, "switchboard-index-")?;
        let _ = self.host.remove(&ctx, &tmp);
        let env = vec![format!("GIT_INDEX_FILE={tmp}")];
        let res = self
            .git_s(&top, &env, &["read-tree", &tree_spec])
            .and_then(|_| self.git_s(&top, &env, &["checkout-index", "-a", "-f"]));
        let _ = self.host.remove(&ctx, &tmp);
        res?;
        for p in added.split('\n') {
            if !p.is_empty() {
                let full = Path::new(&top).join(p);
                let _ = self.host.remove(&ctx, &full.to_string_lossy());
            }
        }
        Ok(())
    }

    fn drop_checkpoints(&self, dir: &str, id: &str) {
        let prefix = format!("refs/switchboard/checkpoints/{id}/");
        let Ok(refs) = self.git_s(dir, &[], &["for-each-ref", "--format=%(refname)", &prefix])
        else {
            return;
        };
        for r in refs.split('\n') {
            if !r.is_empty() {
                let _ = self.git_s(dir, &[], &["update-ref", "-d", r]);
            }
        }
    }

    fn changes(&self, dir: &str, checkpoints: &[String], max: i64) -> HostResult<Patch> {
        let start = Instant::now();
        let top = match self.git_s(dir, &[], &["rev-parse", "--show-toplevel"]) {
            Ok(t) if !t.is_empty() => t,
            _ => {
                return Ok(Patch {
                    no_git: true,
                    ..Default::default()
                });
            }
        };
        let from = self.change_base(&top, checkpoints);
        if from.is_empty() {
            return Ok(Patch {
                top,
                ..Default::default()
            });
        }
        let tree = self.snapshot_tree(&top)?;
        let argv = vec![
            "git".into(),
            "-C".into(),
            top.clone(),
            "-c".into(),
            "core.quotepath=off".into(),
            "diff".into(),
            "-M".into(),
            "--no-color".into(),
            "--no-ext-diff".into(),
            "--no-textconv".into(),
            "--src-prefix=a/".into(),
            "--dst-prefix=b/".into(),
            from.clone(),
            tree.clone(),
        ];
        let r = match self.host.run(
            &Ctx::background(),
            Cmd {
                argv,
                dir: String::new(),
                env: Vec::new(),
                stdin: Vec::new(),
                timeout: Duration::from_secs(60),
                max: max.max(0) as usize,
            },
        ) {
            Ok(r) => r,
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("deadline") || msg.contains("did not answer") {
                    return Err(HostError::Other(ERR_SLOW_DIFF.into()));
                }
                return Err(e);
            }
        };
        if r.code != 0 {
            return Err(HostError::Other(format!(
                "git diff: exit status {}",
                r.code
            )));
        }
        Ok(Patch {
            no_git: false,
            top,
            base: first_checkpoint(checkpoints).to_string(),
            from,
            tree,
            text: clip_lines(&r.out, LINE_CLIP),
            cut: r.cut,
            took: start.elapsed(),
        })
    }

    fn show(&self, top: &str, spec: &str) -> HostResult<String> {
        self.raw(top, &["show", spec])
    }

    fn work(&self, input: WorkIn) -> WorkOut {
        let mut w = WorkOut::default();
        if let Err(e) = self.reachable() {
            w.err = format!("could not check: {e}");
            return w;
        }
        let Ok(top) = self.git_s(&input.cwd, &[], &["rev-parse", "--show-toplevel"]) else {
            w.err = "not in a git repository".into();
            return w;
        };
        w.folder = top.clone();
        let mut paths = BTreeSet::new();
        for p in input.touched.keys() {
            paths.insert(p.clone());
        }
        for p in &input.edited {
            let r = self.repo_path(&top, &input.cwd, p);
            if !r.is_empty() {
                paths.insert(r);
            }
        }
        let base = first_checkpoint(&input.checkpoints).to_string();
        let from = self.change_base(&top, &input.checkpoints);
        if input.worktree.is_empty() && !from.is_empty() {
            for p in self.shell_edits(&top, &from, &input.others) {
                paths.insert(p);
            }
        }
        let landed = if input.repo.is_empty() {
            top.clone()
        } else {
            input.repo.clone()
        };
        let mut merged = true;
        let sorted: Vec<String> = paths.into_iter().collect();
        let now = self.work_blobs(&top, &sorted);
        let head = self.blobs_at(&top, "HEAD", &sorted);
        let landed_head = if landed != top {
            self.blobs_at(&landed, "HEAD", &sorted)
        } else {
            head.clone()
        };
        let at_from = if !from.is_empty() {
            self.blobs_at(&top, &from, &sorted)
        } else {
            BTreeMap::new()
        };
        for p in &sorted {
            let mine = input
                .touched
                .get(p)
                .or_else(|| now.get(p))
                .cloned()
                .unwrap_or_default();
            if !from.is_empty() && mine == at_from.get(p).cloned().unwrap_or_default() {
                continue;
            }
            let head_b = head.get(p).map(String::as_str).unwrap_or("");
            let landed_b = landed_head.get(p).map(String::as_str).unwrap_or("");
            let now_b = now.get(p).map(String::as_str).unwrap_or("");
            let status = if mine == head_b
                || mine == landed_b
                || self.committed_since(&top, &base, p, &mine)
            {
                "committed"
            } else if mine == now_b {
                "uncommitted"
            } else {
                "changed_since"
            };
            merged = merged && status != "uncommitted";
            w.files.push(FileWork {
                path: p.clone(),
                status: status.into(),
            });
        }
        if !input.worktree.is_empty() {
            let wt = Worktree {
                cwd: input.cwd,
                repo: input.repo,
                worktree: input.worktree,
                branch: input.work_branch,
                ignored: input.ignored,
            };
            let left = self
                .leftovers(wt.clone())
                .unwrap_or_else(|_| "changes Switchboard could not check".into());
            merged = merged && left.is_empty();
            w.left = left;
            w.conflicts = self.conflicts(wt).unwrap_or_default();
        }
        w.merged = merged;
        w
    }

    fn hash_edits(&self, cwd: &str, paths: &[String]) -> BTreeMap<String, String> {
        let Ok(top) = self.git_s(cwd, &[], &["rev-parse", "--show-toplevel"]) else {
            return BTreeMap::new();
        };
        let mut rs = Vec::new();
        for p in paths {
            let r = self.repo_path(&top, cwd, p);
            if !r.is_empty() {
                rs.push(r);
            }
        }
        let now = self.work_blobs(&top, &rs);
        let mut blobs = BTreeMap::new();
        for r in rs {
            blobs.insert(r.clone(), now.get(&r).cloned().unwrap_or_default());
        }
        blobs
    }

    fn files(&self, dir: &str) -> Vec<String> {
        if let Ok(out) = self.git_s(dir, &[], &["ls-files", "-co", "--exclude-standard"]) {
            if out.is_empty() {
                return Vec::new();
            }
            return out.split('\n').map(String::from).collect();
        }
        if !self.host.is_local() {
            return Vec::new();
        }
        let mut files = Vec::new();
        walk_files(Path::new(dir), Path::new(dir), &mut files);
        files
    }

    fn policy(&self, dir: &str) -> HostResult<(String, Vec<u8>)> {
        let root = self.root(dir);
        if root.is_empty() {
            return Ok((String::new(), Vec::new()));
        }
        let path = Path::new(&root).join(POLICY_FILE);
        match self
            .host
            .read_file(&Ctx::background(), &path.to_string_lossy(), 1 << 20)
        {
            Ok(b) => Ok((root, b)),
            Err(HostError::NotExist(_)) => Ok((root, Vec::new())),
            Err(e) => Err(e),
        }
    }

    fn bundle_file(&self, dir: &str, refs: &[String]) -> HostResult<String> {
        let ctx = Ctx::background();
        let tmp = self.host.temp_file(&ctx, "switchboard-bundle-")?;
        let mut args = vec!["bundle", "create", &tmp];
        for r in refs {
            args.push(r);
        }
        if let Err(e) = self.git_s(dir, &[], &args) {
            let _ = self.host.remove(&ctx, &tmp);
            return Err(e);
        }
        Ok(tmp)
    }

    fn fetch_bundle_file(&self, dir: &str, path: &str, refspecs: &[String]) -> HostResult<()> {
        let mut args = vec!["fetch", "--no-tags", path];
        for r in refspecs {
            args.push(r);
        }
        self.git_s(dir, &[], &args)?;
        Ok(())
    }
}

/// Dispatch a Go-wire `"repo"` RPC call against any [`RepoOps`] implementation.
///
/// Mirrors Go `Server.repoCall`: `raw_args` is a JSON array of arguments; the reply is a JSON
/// array of non-error return values (or `null` when there are zero non-error return values).
pub fn dispatch_repo(
    ops: &dyn RepoOps,
    name: &str,
    raw_args: &str,
) -> HostResult<Box<RawValue>> {
    let parts: Vec<Box<RawValue>> = serde_json::from_str(raw_args)
        .map_err(|e| HostError::Other(e.to_string()))?;

    let arg_err = |idx: usize, e: serde_json::Error| {
        HostError::Other(format!("{name} argument {idx}: {e}"))
    };
    let need = |want: usize| -> HostResult<()> {
        if parts.len() != want {
            Err(HostError::Other(format!(
                "{name} takes {want} arguments, got {}",
                parts.len()
            )))
        } else {
            Ok(())
        }
    };

    match name {
        "Git" => {
            if parts.len() < 2 {
                return Err(HostError::Other(format!(
                    "{name} takes 3 arguments, got {}",
                    parts.len()
                )));
            }
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let env: Vec<String> = gojson::unmarshal(parts[1].get()).map_err(|e| arg_err(1, e))?;
            let mut args = Vec::with_capacity(parts.len() - 2);
            for (i, p) in parts[2..].iter().enumerate() {
                let a: String = gojson::unmarshal(p.get()).map_err(|e| arg_err(i + 2, e))?;
                args.push(a);
            }
            let out = ops.git(&dir, &env, &args)?;
            Ok(gojson::marshal_raw(&[out]))
        }
        "Root" => {
            need(1)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            Ok(gojson::marshal_raw(&[ops.root(&dir)]))
        }
        "Top" => {
            need(1)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let out = ops.top(&dir)?;
            Ok(gojson::marshal_raw(&[out]))
        }
        "Branch" => {
            need(1)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let out = ops.branch(&dir)?;
            Ok(gojson::marshal_raw(&[out]))
        }
        "UpstreamRef" => {
            need(1)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            Ok(gojson::marshal_raw(&[ops.upstream_ref(&dir)]))
        }
        "AddWorktree" => {
            need(4)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let home: String = gojson::unmarshal(parts[1].get()).map_err(|e| arg_err(1, e))?;
            let wname: String = gojson::unmarshal(parts[2].get()).map_err(|e| arg_err(2, e))?;
            let base: String = gojson::unmarshal(parts[3].get()).map_err(|e| arg_err(3, e))?;
            let out = ops.add_worktree(&dir, &home, &wname, &base)?;
            Ok(gojson::marshal_raw(&[out]))
        }
        "Bases" => {
            need(1)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let out = ops.bases(&dir)?;
            Ok(gojson::marshal_raw(&[out]))
        }
        "SetupWorktree" => {
            need(1)?;
            let input: SetupIn = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let out = ops.setup_worktree(input);
            Ok(gojson::marshal_raw(&[out]))
        }
        "Leftovers" => {
            need(1)?;
            let w: Worktree = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let out = ops.leftovers(w)?;
            Ok(gojson::marshal_raw(&[out]))
        }
        "Conflicts" => {
            need(1)?;
            let w: Worktree = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let out = ops.conflicts(w)?;
            let elem = if out.is_empty() {
                None
            } else {
                Some(out)
            };
            Ok(gojson::marshal_raw(&[elem]))
        }
        "RemoveWorktree" => {
            need(1)?;
            let w: Worktree = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            ops.remove_worktree(w)?;
            Ok(gojson::raw_from_bytes(b"null".to_vec()))
        }
        "Checkpoint" => {
            need(2)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let git_ref: String = gojson::unmarshal(parts[1].get()).map_err(|e| arg_err(1, e))?;
            let out = ops.checkpoint(&dir, &git_ref)?;
            Ok(gojson::marshal_raw(&[out]))
        }
        "Restore" => {
            need(2)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let sha: String = gojson::unmarshal(parts[1].get()).map_err(|e| arg_err(1, e))?;
            ops.restore(&dir, &sha)?;
            Ok(gojson::raw_from_bytes(b"null".to_vec()))
        }
        "DropCheckpoints" => {
            need(2)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let id: String = gojson::unmarshal(parts[1].get()).map_err(|e| arg_err(1, e))?;
            ops.drop_checkpoints(&dir, &id);
            Ok(gojson::raw_from_bytes(b"null".to_vec()))
        }
        "Changes" => {
            need(3)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let cps: Vec<String> =
                gojson::unmarshal(parts[1].get()).map_err(|e| arg_err(1, e))?;
            let max: i64 = gojson::unmarshal(parts[2].get()).map_err(|e| arg_err(2, e))?;
            let out = ops.changes(&dir, &cps, max)?;
            Ok(gojson::marshal_raw(&[out]))
        }
        "Show" => {
            need(2)?;
            let top: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let spec: String = gojson::unmarshal(parts[1].get()).map_err(|e| arg_err(1, e))?;
            let out = ops.show(&top, &spec)?;
            Ok(gojson::marshal_raw(&[out]))
        }
        "Work" => {
            need(1)?;
            let input: WorkIn = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let out = ops.work(input);
            Ok(gojson::marshal_raw(&[out]))
        }
        "HashEdits" => {
            need(2)?;
            let cwd: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let paths: Vec<String> =
                gojson::unmarshal(parts[1].get()).map_err(|e| arg_err(1, e))?;
            let out = ops.hash_edits(&cwd, &paths);
            Ok(gojson::marshal_raw(&[out]))
        }
        "Files" => {
            need(1)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let out = ops.files(&dir);
            let elem = if out.is_empty() { None } else { Some(out) };
            Ok(gojson::marshal_raw(&[elem]))
        }
        "Policy" => {
            need(1)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let (root, data) = ops.policy(&dir)?;
            let b64_val: Option<String> = if data.is_empty() {
                None
            } else {
                use base64::engine::general_purpose::STANDARD;
                use base64::Engine;
                Some(STANDARD.encode(&data))
            };
            Ok(gojson::marshal_raw(&(root, b64_val)))
        }
        "BundleFile" => {
            need(2)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let refs: Vec<String> =
                gojson::unmarshal(parts[1].get()).map_err(|e| arg_err(1, e))?;
            let out = ops.bundle_file(&dir, &refs)?;
            Ok(gojson::marshal_raw(&[out]))
        }
        "FetchBundleFile" => {
            need(3)?;
            let dir: String = gojson::unmarshal(parts[0].get()).map_err(|e| arg_err(0, e))?;
            let path: String = gojson::unmarshal(parts[1].get()).map_err(|e| arg_err(1, e))?;
            let refspecs: Vec<String> =
                gojson::unmarshal(parts[2].get()).map_err(|e| arg_err(2, e))?;
            ops.fetch_bundle_file(&dir, &path, &refspecs)?;
            Ok(gojson::raw_from_bytes(b"null".to_vec()))
        }
        other => Err(HostError::Other(format!(
            "unknown repo operation {}",
            gojson::go_quote(other)
        ))),
    }
}

fn clip_lines(b: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut rest = b;
    while !rest.is_empty() {
        let (line, next) = match rest.iter().position(|&c| c == b'\n') {
            Some(pos) => (&rest[..pos], &rest[pos + 1..]),
            None => (rest, &[][..]),
        };
        out.extend_from_slice(&line[..line.len().min(n)]);
        out.push(b'\n');
        rest = next;
    }
    out
}

fn counted(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

fn name_some(names: &[String], n: usize) -> String {
    if names.len() <= n {
        names.join(", ")
    } else {
        format!("{} and {} more", names[..n].join(", "), names.len() - n)
    }
}

fn tail_lines(s: &str, n: usize) -> String {
    let trimmed = s.trim_end_matches('\n');
    let lines: Vec<&str> = trimmed.split('\n').collect();
    let start = lines.len().saturating_sub(n);
    let mut out = lines[start..].join("\n");
    if out.len() > 4000 {
        let mut cut = out.len() - 4000;
        while cut < out.len() && !out.is_char_boundary(cut) {
            cut += 1;
        }
        out = out[cut..].to_string();
    }
    out.trim().to_string()
}

fn clean_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn real_path_prefix(p: &Path) -> PathBuf {
    let clean = clean_path(p);
    let mut dir = clean.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(r) = std::fs::canonicalize(&dir) {
            let mut out = r;
            for seg in rest.into_iter().rev() {
                out.push(seg);
            }
            return out;
        }
        let Some(parent) = dir.parent() else {
            return p.to_path_buf();
        };
        if parent == dir {
            return p.to_path_buf();
        }
        if let Some(base) = dir.file_name() {
            rest.push(base.to_os_string());
        }
        dir = parent.to_path_buf();
    }
}

fn to_slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn walk_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    if out.len() >= 5000 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if out.len() >= 5000 {
            return;
        }
        let p = entry.path();
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            if p != root && (name_s.starts_with('.') || name_s == "node_modules") {
                continue;
            }
            walk_files(root, &p, out);
        } else if let Ok(rel) = p.strip_prefix(root) {
            out.push(rel.to_string_lossy().into_owned());
        }
    }
}
