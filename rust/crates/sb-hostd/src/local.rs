//! Self-contained local `Host` implementation, ported from `switchboard/host/local.go`,
//! `host/redact.go`, and `host/quote.go`.
//!
//! Uses `sb-sys` directly for process groups, tree termination, CPU/memory load, and
//! process tree usage so `sb-hostd` is completely standalone.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use crossbeam_channel::{bounded, Receiver};
use parking_lot::Mutex;
use rand::RngExt;

use sb_hosts::{
    Cmd, CmdResult, Ctx, FileInfo, Host, HostError, HostResult, Info, Load, Proc, Spec, State,
    Usage,
};

use crate::sys;

const DEFAULT_MAX: usize = 64 << 20;
const STDERR_MAX: usize = 64 << 10;
const MAX_LINE: usize = 64 << 20;

/// Local host implementation executing processes and file operations on this machine.
#[derive(Debug, Default, Clone)]
pub struct LocalHost;

impl LocalHost {
    pub fn new() -> Self {
        Self
    }

    /// Run a command with Go's signed `max` semantics (`0` = 64 MiB default, `< 0` = unlimited).
    pub fn run_with_max(&self, ctx: &Ctx, c: Cmd, raw_max: i64) -> HostResult<CmdResult> {
        if c.argv.is_empty() {
            return Err(HostError::Other("empty command".into()));
        }
        let ctx = if !c.timeout.is_zero() {
            ctx.with_timeout(c.timeout)
        } else {
            ctx.clone()
        };
        if let Some(e) = ctx.err() {
            return Err(e);
        }

        let prog = resolve(&c.argv[0], &c.env);
        let mut cmd = Command::new(&prog);
        cmd.args(&c.argv[1..]);
        if !c.dir.is_empty() {
            cmd.current_dir(&c.dir);
        }
        for kv in &c.env {
            if let Some((k, v)) = kv.split_once('=') {
                cmd.env(k, v);
            }
        }
        if !c.stdin.is_empty() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let mut child = sys::start_process(&mut cmd, false).map_err(HostError::from)?;
        let pid = child.id();

        if let Some(mut stdin) = child.stdin.take() {
            let input = c.stdin;
            thread::spawn(move || {
                let _ = stdin.write_all(&input);
                let _ = stdin.flush();
            });
        }

        let max_out = if raw_max == 0 {
            DEFAULT_MAX
        } else if raw_max < 0 {
            usize::MAX
        } else {
            raw_max as usize
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let out_handle = thread::spawn(move || -> (Vec<u8>, bool) {
            match stdout {
                Some(r) => read_capped(r, max_out),
                None => (Vec::new(), false),
            }
        });
        let err_handle = thread::spawn(move || -> Vec<u8> {
            match stderr {
                Some(r) => read_capped(r, STDERR_MAX).0,
                None => Vec::new(),
            }
        });

        let mut killed_by_ctx: Option<HostError> = None;
        let status = 'wait: loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if let Some(e) = ctx.err() {
                        killed_by_ctx = Some(e);
                        sys::kill_tree(pid);
                        let _ = child.kill();
                        let wait_dl = Instant::now() + Duration::from_secs(2);
                        loop {
                            match child.try_wait() {
                                Ok(Some(st)) => break 'wait st,
                                Ok(None) if Instant::now() < wait_dl => {
                                    thread::sleep(Duration::from_millis(10));
                                }
                                _ => {
                                    let _ = child.kill();
                                    return Err(killed_by_ctx.unwrap());
                                }
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(HostError::from(e)),
            }
        };

        let (out, cut) = out_handle.join().unwrap_or_default();
        let err = err_handle.join().unwrap_or_default();

        if let Some(e) = killed_by_ctx {
            return Err(e);
        }
        if let Some(e) = ctx.err() {
            return Err(e);
        }

        let code = exit_code(&status);
        Ok(CmdResult {
            out,
            err,
            code,
            cut,
        })
    }
}

fn read_capped(mut r: impl Read, max: usize) -> (Vec<u8>, bool) {
    let mut buf = Vec::new();
    let mut cut = false;
    let mut chunk = [0u8; 32 << 10];
    loop {
        match r.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let room = max.saturating_sub(buf.len());
                if room < n {
                    cut = true;
                }
                if room > 0 {
                    buf.extend_from_slice(&chunk[..room.min(n)]);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (buf, cut)
}

#[cfg(unix)]
fn exit_code(st: &std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    if let Some(c) = st.code() {
        c
    } else if let Some(sig) = st.signal() {
        128 + sig
    } else {
        -1
    }
}

#[cfg(not(unix))]
fn exit_code(st: &std::process::ExitStatus) -> i32 {
    st.code().unwrap_or(-1)
}

/// Create a uniquely named empty temporary file in `dir` with `prefix` (Go `os.CreateTemp`).
pub fn create_temp_in(dir: &Path, prefix: &str) -> io::Result<(File, PathBuf)> {
    let mut rng = rand::rng();
    for _ in 0..10_000 {
        let n: u64 = rng.random();
        let name = format!("{prefix}{n:016x}");
        let path = dir.join(name);
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create unique temporary file",
    ))
}

impl Host for LocalHost {
    fn name(&self) -> &str {
        ""
    }

    fn is_local(&self) -> bool {
        true
    }

    fn state(&self) -> State {
        State::Connected
    }

    fn info(&self, _ctx: &Ctx) -> HostResult<Info> {
        let home = sys::user_home_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let temp = std::env::temp_dir().to_string_lossy().into_owned();
        let data = sys::user_data_dir(&home);
        let cores = thread::available_parallelism()
            .map(|n| n.get() as i32)
            .unwrap_or(1);
        let shell = std::env::var("SHELL").unwrap_or_default();
        let path = std::env::var("PATH").unwrap_or_default();
        Ok(Info {
            os: sys::go_os().into(),
            arch: sys::go_arch().into(),
            home,
            temp,
            data,
            cores,
            shell,
            path,
            env: Vec::new(),
        })
    }

    fn run(&self, ctx: &Ctx, c: Cmd) -> HostResult<CmdResult> {
        let raw_max = c.max as i64;
        self.run_with_max(ctx, c, raw_max)
    }

    fn start(
        &self,
        s: Spec,
        on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    ) -> HostResult<Arc<dyn Proc>> {
        if s.argv.is_empty() {
            return Err(HostError::Other("empty command".into()));
        }
        let prog = resolve(&s.argv[0], &s.env);
        let mut cmd = Command::new(&prog);
        cmd.args(&s.argv[1..]);
        if !s.dir.is_empty() {
            cmd.current_dir(&s.dir);
        }
        for kv in &s.env {
            if let Some((k, v)) = kv.split_once('=') {
                cmd.env(k, v);
            }
        }
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let mut child = sys::start_process(&mut cmd, s.low).map_err(HostError::from)?;
        let pid = child.id() as i32;
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HostError::Other("missing stdout pipe".into()))?;
        let stderr = child.stderr.take();

        let (done_tx, done_rx) = bounded::<()>(0);
        let tail = Arc::new(Tail::new(4096));
        let err_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

        let stderr_tail = tail.clone();
        let stderr_handle = thread::spawn(move || {
            if let Some(mut r) = stderr {
                let mut buf = [0u8; 4096];
                loop {
                    match r.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => stderr_tail.push(&buf[..n]),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            }
        });

        let proc_err = err_slot.clone();
        thread::spawn(move || {
            read_lines(stdout, &*on_line);
            let _ = stderr_handle.join();
            let wait_err = match child.wait() {
                Ok(st) if st.success() => None,
                Ok(st) => Some(format_exit_status(&st)),
                Err(e) => Some(e.to_string()),
            };
            *proc_err.lock() = wait_err;
            drop(done_tx);
        });

        Ok(Arc::new(LocalProc {
            pid,
            stdin: Mutex::new(stdin),
            stderr: tail,
            done: done_rx,
            err: err_slot,
        }))
    }

    fn read_file(&self, _ctx: &Ctx, path: &str, max: i64) -> HostResult<Vec<u8>> {
        let mut f = File::open(path).map_err(HostError::from)?;
        let mut out = Vec::new();
        if max <= 0 {
            f.read_to_end(&mut out).map_err(HostError::from)?;
        } else {
            f.take(max as u64)
                .read_to_end(&mut out)
                .map_err(HostError::from)?;
        }
        Ok(out)
    }

    fn write_file(&self, _ctx: &Ctx, path: &str, data: &[u8], mode: u32) -> HostResult<()> {
        fs::write(path, data).map_err(HostError::from)?;
        if mode != 0 {
            let _ = sys::set_mode(Path::new(path), mode);
        }
        Ok(())
    }

    fn stat(&self, _ctx: &Ctx, path: &str) -> HostResult<FileInfo> {
        let st = fs::metadata(path).map_err(HostError::from)?;
        Ok(FileInfo {
            dir: st.is_dir(),
            size: st.len() as i64,
            mod_time: st.modified().unwrap_or(UNIX_EPOCH),
        })
    }

    fn remove(&self, _ctx: &Ctx, path: &str) -> HostResult<()> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::IsADirectory || is_dir_remove_err(&e) => {
                fs::remove_dir(path).map_err(HostError::from)
            }
            Err(e) => Err(HostError::from(e)),
        }
    }

    fn remove_all(&self, _ctx: &Ctx, path: &str) -> HostResult<()> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.is_dir() {
                    fs::remove_dir_all(path).map_err(HostError::from)
                } else {
                    fs::remove_file(path).map_err(HostError::from)
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(HostError::from(e)),
        }
    }

    fn mkdir_all(&self, _ctx: &Ctx, path: &str, mode: u32) -> HostResult<()> {
        if mode != 0 {
            sys::mkdir_all_mode(Path::new(path), mode).map_err(HostError::from)
        } else {
            fs::create_dir_all(path).map_err(HostError::from)
        }
    }

    fn real_path(&self, _ctx: &Ctx, path: &str) -> HostResult<String> {
        let p = fs::canonicalize(path).map_err(HostError::from)?;
        Ok(p.to_string_lossy().into_owned())
    }

    fn copy_file(&self, _ctx: &Ctx, src: &str, dst: &str) -> HostResult<()> {
        let mut input = File::open(src).map_err(HostError::from)?;
        let st = input.metadata().map_err(HostError::from)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut out = opts.open(dst).map_err(HostError::from)?;
        io::copy(&mut input, &mut out).map_err(HostError::from)?;
        drop(out);
        if let Ok(mtime) = st.modified() {
            let _ = sys::set_modified(Path::new(dst), mtime);
        }
        Ok(())
    }

    fn temp_file(&self, _ctx: &Ctx, prefix: &str) -> HostResult<String> {
        let (f, path) = create_temp_in(&std::env::temp_dir(), prefix).map_err(HostError::from)?;
        drop(f);
        Ok(path.to_string_lossy().into_owned())
    }

    fn read_at(&self, _ctx: &Ctx, path: &str, off: i64, n: usize) -> HostResult<Vec<u8>> {
        let mut f = File::open(path).map_err(HostError::from)?;
        if off > 0 {
            f.seek(SeekFrom::Start(off as u64))
                .map_err(HostError::from)?;
        }
        let mut buf = vec![0u8; n];
        let mut total = 0;
        while total < n {
            match f.read(&mut buf[total..]) {
                Ok(0) => break,
                Ok(k) => total += k,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(HostError::from(e)),
            }
        }
        buf.truncate(total);
        Ok(buf)
    }

    fn append(&self, _ctx: &Ctx, path: &str, data: &[u8]) -> HostResult<()> {
        let mut opts = OpenOptions::new();
        opts.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(path).map_err(HostError::from)?;
        f.write_all(data).map_err(HostError::from)?;
        Ok(())
    }

    fn load(&self, _ctx: &Ctx) -> HostResult<Load> {
        Ok(sys::load_to_host(sb_sys::read_load()))
    }

    fn usage(&self, _ctx: &Ctx, pids: &[i32]) -> HostResult<HashMap<i32, Usage>> {
        let procs = sb_sys::read_procs();
        let mut out = HashMap::with_capacity(pids.len());
        for &pid in pids {
            out.insert(pid, sys::usage_to_host(sb_sys::tree_usage(&procs, pid)));
        }
        Ok(out)
    }

    fn relay(&self, _ctx: &Ctx, port: u16) -> HostResult<u16> {
        Ok(port)
    }
}

fn is_dir_remove_err(e: &io::Error) -> bool {
    #[cfg(unix)]
    {
        matches!(e.raw_os_error(), Some(libc::EPERM) | Some(libc::EISDIR))
    }
    #[cfg(not(unix))]
    {
        let _ = e;
        false
    }
}

#[cfg(unix)]
fn format_exit_status(st: &std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    if let Some(code) = st.code() {
        format!("exit status {code}")
    } else if let Some(sig) = st.signal() {
        format!("signal: {sig}")
    } else {
        "exit status -1".into()
    }
}

#[cfg(not(unix))]
fn format_exit_status(st: &std::process::ExitStatus) -> String {
    format!("exit status {}", st.code().unwrap_or(-1))
}

struct LocalProc {
    pid: i32,
    stdin: Mutex<Option<ChildStdin>>,
    stderr: Arc<Tail>,
    done: Receiver<()>,
    err: Arc<Mutex<Option<String>>>,
}

impl Proc for LocalProc {
    fn write(&self, line: &[u8]) -> HostResult<()> {
        let mut guard = self.stdin.lock();
        let Some(stdin) = guard.as_mut() else {
            return Err(HostError::Other("stdin closed".into()));
        };
        stdin.write_all(line).map_err(HostError::from)?;
        stdin.flush().map_err(HostError::from)?;
        Ok(())
    }

    fn close_input(&self) -> HostResult<()> {
        let mut guard = self.stdin.lock();
        let _ = guard.take();
        Ok(())
    }

    fn done(&self) -> Receiver<()> {
        self.done.clone()
    }

    fn err(&self) -> Option<HostError> {
        let _ = self.done.recv();
        self.err.lock().clone().map(HostError::Other)
    }

    fn stderr(&self) -> String {
        self.stderr.to_string()
    }

    fn kill(&self) {
        if self.pid > 0 {
            sys::kill_tree(self.pid as u32);
        }
    }

    fn pid(&self) -> i32 {
        self.pid
    }

    fn lost(&self) -> bool {
        false
    }
}

/// Rolling tail buffer for stderr (Go `host.Tail`).
pub struct Tail {
    mu: Mutex<Vec<u8>>,
    max: usize,
}

impl Tail {
    pub fn new(max: usize) -> Self {
        Self {
            mu: Mutex::new(Vec::new()),
            max,
        }
    }

    pub fn push(&self, b: &[u8]) {
        let mut g = self.mu.lock();
        g.extend_from_slice(b);
        if g.len() > self.max {
            let drop_n = g.len() - self.max;
            g.drain(..drop_n);
        }
    }
}

impl std::fmt::Display for Tail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let g = self.mu.lock();
        f.write_str(&String::from_utf8_lossy(&g))
    }
}

/// Line reader ported from Go `host.ReadLines`: reads lines up to 64 MiB, trims trailing `\n`
/// and `\r`, drops over-long lines without OOMing.
pub fn read_lines(r: impl Read, on_line: &(dyn Fn(&[u8]) + Send + Sync)) {
    let mut br = BufReader::with_capacity(1 << 20, r);
    let mut line: Vec<u8> = Vec::new();
    let mut long = false;
    loop {
        let buf = match br.fill_buf() {
            Ok(b) if b.is_empty() => {
                if !long && !line.is_empty() {
                    emit_line(&line, on_line);
                }
                return;
            }
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                if !long && !line.is_empty() {
                    emit_line(&line, on_line);
                }
                return;
            }
        };
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if !long && line.len() + take > MAX_LINE {
                long = true;
                line.clear();
            }
            if !long {
                line.extend_from_slice(&buf[..take]);
                emit_line(&line, on_line);
            }
            line.clear();
            long = false;
            br.consume(take);
        } else {
            let n = buf.len();
            if !long && line.len() + n > MAX_LINE {
                long = true;
                line.clear();
            }
            if !long {
                line.extend_from_slice(buf);
            }
            br.consume(n);
        }
    }
}

fn emit_line(raw: &[u8], on_line: &(dyn Fn(&[u8]) + Send + Sync)) {
    let s = raw.strip_suffix(b"\n").unwrap_or(raw);
    let s = s.strip_suffix(b"\r").unwrap_or(s);
    on_line(s);
}

/// Resolve `name` against any `PATH=` entry in `env` (Go `host.resolve`).
pub fn resolve(name: &str, env: &[String]) -> String {
    if name.contains(std::path::MAIN_SEPARATOR) {
        return name.to_string();
    }
    let mut path_val = "";
    for kv in env {
        if let Some(v) = kv.strip_prefix("PATH=") {
            path_val = v;
        }
    }
    if path_val.is_empty() {
        return name.to_string();
    }
    for dir in std::env::split_paths(path_val) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let cand = dir.join(name);
        if let Ok(meta) = fs::metadata(&cand) {
            if sys::is_executable(&meta) {
                return cand.to_string_lossy().into_owned();
            }
        }
    }
    name.to_string()
}

/// Go `host.Redact`: replaces `sk-ant-...`, `(?i)bearer\s+...`, and `/mcp/...` with `[hidden]`.
pub fn redact(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        // 1. sk-ant-[A-Za-z0-9_-]+
        if bytes[i..].starts_with(b"sk-ant-") {
            let mut j = i + 7;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'-')
            {
                j += 1;
            }
            if j > i + 7 {
                out.push_str("[hidden]");
                i = j;
                continue;
            }
        }
        // 2. (?i)bearer\s+[A-Za-z0-9._~+/=-]+
        if bytes.len() - i >= 7 && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer") {
            let mut ws = i + 6;
            while ws < bytes.len() && bytes[ws].is_ascii_whitespace() {
                ws += 1;
            }
            if ws > i + 6 {
                let mut j = ws;
                while j < bytes.len() && is_bearer_token_char(bytes[j]) {
                    j += 1;
                }
                if j > ws {
                    out.push_str("[hidden]");
                    i = j;
                    continue;
                }
            }
        }
        // 3. /mcp/[A-Za-z0-9]+
        if bytes[i..].starts_with(b"/mcp/") {
            let mut j = i + 5;
            while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                j += 1;
            }
            if j > i + 5 {
                out.push_str("[hidden]");
                i = j;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_bearer_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

/// Go `host.Quote`.
pub fn quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    let safe = s
        .chars()
        .all(|r| r.is_ascii_alphanumeric() || "@%_+=:,./-".contains(r));
    if safe && !s.starts_with('-') && !s.starts_with('=') {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Go `host.Line`.
pub fn line(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            if a.len() > 1 && a.starts_with('-') && quote(&a[1..]) == a[1..] {
                a.clone()
            } else {
                quote(a)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Go `host.Wrap` / `host.RemoteCommand` for `Host::terminal`.
pub fn remote_command(script: &str) -> String {
    let b = STANDARD.encode(script.as_bytes());
    format!(
        r#"exec sh -c 'b={b}; s=$(printf %s "$b" | base64 -D 2>/dev/null) || s=$(printf %s "$b" | base64 -d); eval "$s"'"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_matches_go_patterns() {
        assert_eq!(
            redact("key=sk-ant-abc_123-XYZ bearer tok.en+1/2= url=/mcp/abc123/x"),
            "key=[hidden] [hidden] url=[hidden]/x"
        );
        assert_eq!(redact("Bearer   SECRET"), "[hidden]");
        assert_eq!(redact("plain error message"), "plain error message");
    }
}
