//! Repository operations, independent of Hub and UI state.
use anyhow::{bail, Result};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

pub mod adopt;
pub mod archive;
pub mod changes;
pub mod cleanup;
pub mod demo_changes;
pub mod diff;
pub mod finish;
pub mod overlap;
pub mod policy;
pub mod repository;
pub mod stage;
pub mod transport;
pub mod work;
pub mod work_since;

pub use changes::*;
pub use repository::*;
pub use stage::*;
pub use work::*;

pub const REMOTE_GIT_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(3);
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub const POLICY_FILE: &str = ".switchboard.json";
pub const LINE_CLIP: usize = 4096;

/// Command specification passed to a [`Runner`].
#[derive(Default, Debug, Clone)]
pub struct Cmd {
    pub argv: Vec<String>,
    pub dir: String,
    pub env: Vec<String>,
    pub stdin: Vec<u8>,
    pub timeout: Duration,
    pub max: usize,
}

#[derive(Default, Debug, Clone)]
pub struct Output {
    pub out: Vec<u8>,
    pub err: Vec<u8>,
    pub code: i32,
    pub cut: bool,
}

pub trait Runner: Send + Sync {
    fn is_local(&self) -> bool;
    fn run(&self, cmd: Cmd) -> Result<Output>;

    fn is_windows(&self) -> bool {
        self.is_local() && cfg!(windows)
    }

    fn stat(&self, p: &str) -> Result<bool> {
        if !self.is_local() {
            bail!("host stat unavailable")
        }
        match std::fs::metadata(p) {
            Ok(m) => Ok(m.is_dir()),
            Err(e) => Err(e.into()),
        }
    }

    fn read(&self, p: &str) -> Result<Vec<u8>> {
        if !self.is_local() {
            bail!("host read unavailable")
        }
        Ok(std::fs::read(p)?)
    }

    fn read_max(&self, p: &str, max: usize) -> Result<Vec<u8>> {
        let mut b = self.read(p)?;
        if max > 0 && b.len() > max {
            b.truncate(max);
        }
        Ok(b)
    }

    fn copy(&self, a: &str, b: &str) -> Result<()> {
        if !self.is_local() {
            bail!("host copy unavailable")
        }
        std::fs::copy(a, b)?;
        Ok(())
    }

    fn remove(&self, p: &str) -> Result<()> {
        if !self.is_local() {
            bail!("host remove unavailable")
        }
        std::fs::remove_file(p)?;
        Ok(())
    }

    fn mkdir(&self, p: &str) -> Result<()> {
        if !self.is_local() {
            bail!("host mkdir unavailable")
        }
        std::fs::create_dir_all(p)?;
        Ok(())
    }

    fn temp_file(&self) -> Result<String> {
        self.temp_file_prefixed("switchboard-index-")
    }

    fn temp_file_prefixed(&self, prefix: &str) -> Result<String> {
        if !self.is_local() {
            bail!("host temp unavailable")
        }
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "{prefix}{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)?;
        Ok(p.to_string_lossy().into())
    }

    fn reachable(&self) -> Result<()> {
        Ok(())
    }
}

pub struct Local;

fn read_capped_stream(mut r: impl Read, max: usize) -> std::io::Result<(Vec<u8>, bool)> {
    if max == 0 {
        let mut b = Vec::new();
        r.read_to_end(&mut b)?;
        return Ok((b, false));
    }
    let mut b = Vec::new();
    let mut buf = [0u8; 8192];
    let mut cut = false;
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if b.len() < max {
            let take = (max - b.len()).min(n);
            b.extend_from_slice(&buf[..take]);
            if take < n {
                cut = true;
            }
        } else {
            cut = true;
        }
    }
    Ok((b, cut))
}

impl Runner for Local {
    fn is_local(&self) -> bool {
        true
    }

    fn run(&self, cmd: Cmd) -> Result<Output> {
        let mut c = Command::new(&cmd.argv[0]);
        c.args(&cmd.argv[1..]);
        if !cmd.dir.is_empty() {
            c.current_dir(&cmd.dir);
        }
        for e in cmd.env {
            if let Some((k, v)) = e.split_once('=') {
                c.env(k, v);
            }
        }
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&cmd.stdin);
        }
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let max = cmd.max;
        let out_thread = std::thread::spawn(move || read_capped_stream(stdout, max));
        let err_thread = std::thread::spawn(move || {
            let mut b = Vec::new();
            stderr.read_to_end(&mut b).map(|_| b)
        });
        let start = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if !cmd.timeout.is_zero() && start.elapsed() >= cmd.timeout {
                let _ = child.kill();
                let _ = child.wait();
                bail!("context deadline exceeded")
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let (out, cut) = out_thread
            .join()
            .map_err(|_| anyhow::anyhow!("stdout reader panicked"))??;
        let err = err_thread
            .join()
            .map_err(|_| anyhow::anyhow!("stderr reader panicked"))??;
        Ok(Output {
            out,
            err,
            code: status.code().unwrap_or(-1),
            cut,
        })
    }
}

/// Go `repo.Ops` interface.
pub trait Ops: Send + Sync {
    fn git_cmd(&self, dir: &str, env: &[String], args: &[&str]) -> Result<String>;
    fn root(&self, dir: &str) -> String;
    fn top(&self, dir: &str) -> Result<String>;
    fn branch(&self, dir: &str) -> Result<String>;
    fn upstream_ref(&self, dir: &str) -> String;
    fn add_worktree(&self, dir: &str, home: &str, name: &str, base: &str) -> Result<Added>;
    fn bases(&self, dir: &str) -> Result<Bases>;
    fn setup_worktree(&self, input: &SetupIn) -> SetupOut;
    fn leftovers(&self, w: &Worktree) -> Result<String>;
    fn conflicts(&self, w: &Worktree) -> Result<Vec<String>>;
    fn remove_worktree(&self, w: &Worktree) -> Result<()>;
    fn checkpoint(&self, dir: &str, r: &str) -> Result<String>;
    fn restore(&self, dir: &str, sha: &str) -> Result<()>;
    fn drop_checkpoints(&self, dir: &str, id: &str);
    fn changes(&self, dir: &str, checkpoints: &[String], max: usize) -> Result<Patch>;
    fn show(&self, top: &str, spec: &str) -> Result<String>;
    fn work(&self, input: &WorkIn) -> WorkOut;
    fn hash_edits(&self, cwd: &str, paths: &[String]) -> BTreeMap<String, String>;
    fn files(&self, dir: &str) -> Vec<String>;
    fn policy(&self, dir: &str) -> Result<(String, Vec<u8>)>;
    fn bundle_file(&self, dir: &str, refs: &[String]) -> Result<String>;
    fn fetch_bundle_file(&self, dir: &str, path: &str, refs: &[String]) -> Result<()>;
}

pub struct Direct<R: Runner = Local> {
    pub runner: R,
}

impl Default for Direct {
    fn default() -> Self {
        Self { runner: Local }
    }
}

impl<R: Runner> Direct<R> {
    pub fn run(&self, dir: &str, env: &[String], args: &[&str], stdin: &[u8]) -> Result<Output> {
        self.run_timeout(dir, env, Duration::ZERO, args, stdin)
    }

    pub fn run_timeout(
        &self,
        dir: &str,
        env: &[String],
        timeout: Duration,
        args: &[&str],
        stdin: &[u8],
    ) -> Result<Output> {
        let timeout = if timeout.is_zero() && !self.runner.is_local() {
            REMOTE_GIT_TIMEOUT
        } else {
            timeout
        };
        self.runner.run(Cmd {
            argv: [
                vec!["git".into(), "-C".into(), dir.into()],
                args.iter().map(|s| s.to_string()).collect(),
            ]
            .concat(),
            dir: String::new(),
            env: env.to_vec(),
            stdin: stdin.to_vec(),
            timeout,
            max: 0,
        })
    }

    pub fn raw(&self, dir: &str, args: &[&str]) -> Result<String> {
        self.git_env(dir, &[], args, false)
    }

    pub fn git(&self, dir: &str, args: &[&str]) -> Result<String> {
        self.git_env(dir, &[], args, true)
    }

    pub fn git_env(&self, dir: &str, env: &[String], args: &[&str], trim: bool) -> Result<String> {
        let r = self
            .run(dir, env, args, &[])
            .map_err(|e| anyhow::anyhow!("git {}: {e}", args[0]))?;
        if r.code != 0 {
            bail!(
                "git {}: {}",
                args[0],
                if r.err.is_empty() {
                    format!("exit status {}", r.code)
                } else {
                    String::from_utf8_lossy(&r.err).trim().to_owned()
                }
            );
        }
        if r.cut {
            bail!(
                "git {}: its output is larger than Switchboard reads",
                args[0]
            );
        }
        let s = String::from_utf8_lossy(&r.out).into_owned();
        Ok(if trim { s.trim().into() } else { s })
    }

    pub fn top(&self, dir: &str) -> Result<String> {
        self.git(dir, &["rev-parse", "--show-toplevel"])
    }

    pub fn root(&self, dir: &str) -> String {
        let Ok(common) = self.git(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ) else {
            return String::new();
        };
        let p = Path::new(&common);
        if p.file_name().is_some_and(|s| s == ".git") {
            p.parent().unwrap().to_string_lossy().into()
        } else {
            self.top(dir).unwrap_or_default()
        }
    }

    pub fn branch(&self, dir: &str) -> Result<String> {
        let r = self.run(dir, &[], &["branch", "--show-current"], &[])?;
        if r.code != 0 {
            bail!("git branch: exit status {}", r.code);
        }
        Ok(String::from_utf8_lossy(&r.out).trim().into())
    }

    pub fn show(&self, dir: &str, spec: &str) -> Result<String> {
        self.raw(dir, &["show", spec])
    }
}

pub fn clip_lines(b: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for line in b.split_inclusive(|c| *c == b'\n') {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        out.extend_from_slice(&line[..line.len().min(n)]);
        out.push(b'\n');
    }
    out
}

pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.truncate(out.len().min(32));
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "session".into()
    } else {
        out.into()
    }
}

pub fn first_checkpoint(c: &[String]) -> &str {
    c.iter()
        .find(|s| !s.is_empty())
        .map(String::as_str)
        .unwrap_or("")
}

pub fn checkpoint_ref(id: &str, n: usize) -> String {
    format!("refs/switchboard/checkpoints/{id}/{n}")
}

pub fn name_some(names: &[String], n: usize) -> String {
    if names.len() <= n {
        names.join(", ")
    } else {
        format!("{} and {} more", names[..n].join(", "), names.len() - n)
    }
}

pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

pub fn tail(s: &str, n: usize) -> String {
    let lines: Vec<_> = s.trim_end_matches('\n').split('\n').collect();
    let joined = lines[lines.len().saturating_sub(n)..].join("\n");
    let mut cut = joined.len().saturating_sub(4000);
    while !joined.is_char_boundary(cut) {
        cut += 1;
    }
    joined[cut..].trim().into()
}

/// Go `oneLine`: trims whitespace, clips at the first newline with `" …"`, and caps at 160 runes.
pub fn one_line(s: &str) -> String {
    let mut s = s.trim().to_owned();
    if let Some(i) = s.find('\n') {
        s.truncate(i);
        s.push_str(" …");
    }
    if s.chars().count() > 160 {
        let mut out: String = s.chars().take(160).collect();
        out.push('…');
        out
    } else {
        s
    }
}

/// Go `clipRunes`: truncates to `n` Unicode scalar values and appends `"..."` when longer.
pub fn clip_runes(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(n).collect();
        out.push_str("...");
        out
    }
}

/// Go `shortPath`: replaces `$HOME` prefix with `~` and keeps the last 3 path segments when > 4 parts.
pub fn short_path(p: &str) -> String {
    let mut s = p.to_owned();
    if let Some(home) = std::env::var_os("HOME").map(|h| h.to_string_lossy().into_owned()) {
        if !home.is_empty() && s.starts_with(&home) {
            s = format!("~{}", &s[home.len()..]);
        }
    }
    let sep = std::path::MAIN_SEPARATOR;
    let parts: Vec<&str> = s.split(sep).collect();
    if parts.len() > 4 {
        format!("…{sep}{}", parts[parts.len() - 3..].join(&sep.to_string()))
    } else {
        s
    }
}

/// Go `worktreeHome` for the local host (uses `data_dir` or falls back to `std::env::temp_dir()`).
pub fn worktree_home_local(data_dir: Option<&Path>) -> std::path::PathBuf {
    let base = data_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    base.join("switchboard").join("worktrees")
}

/// Go `repo.WorktreeTop(o Ops, w Worktree) string`.
pub fn worktree_top(ops: &dyn Ops, w: &Worktree) -> String {
    if w.worktree.is_empty() {
        String::new()
    } else {
        ops.top(&w.cwd).unwrap_or_else(|_| w.worktree.clone())
    }
}
