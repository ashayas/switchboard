//! This machine as a host (port of `host/local.go`), plus the process-running plumbing that the
//! SSH and Docker transports share: capped output capture, context-aware waiting,
//! [`read_lines`] and [`Tail`].

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{bounded, select, Receiver, Sender};
use parking_lot::Mutex;

use crate::sysproc::{self, Reaper};
use crate::types::{
    Cmd, CmdResult, Ctx, ExitError, FileInfo, Host, HostError, HostResult, Info, Load, Proc,
    Spec, State, Usage,
};

/// Go `defaultMax`: output kept from a command when [`Cmd::max`] is 0.
pub const DEFAULT_MAX: i64 = 64 << 20;
/// Go `maxLine`: lines longer than this are skipped by [`read_lines`].
pub const MAX_LINE: usize = 64 << 20;
const ERR_MAX: i64 = 64 << 10;
const WAIT_DELAY: Duration = Duration::from_secs(2);

/// Starts a prepared command, e.g. at a lower priority or in a sandbox (Go `Local.Starter`).
pub type Starter = Arc<dyn Fn(&mut Command, bool) -> io::Result<Child> + Send + Sync>;
/// Called with the pid once a started process has been reaped (Go `Local.Reaped`).
pub type Reaped = Arc<dyn Fn(i32) + Send + Sync>;

/// Go `host.Local`.
#[derive(Clone, Default)]
pub struct Local {
    pub starter: Option<Starter>,
    pub reaped: Option<Reaped>,
}

impl Local {
    pub fn new() -> Self {
        Self::default()
    }
}

// ---------------------------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------------------------

/// Go `time.Duration.String()`, used in messages such as "the host did not answer in 2m0s".
pub(crate) fn go_duration(d: Duration) -> String {
    let ns = d.as_nanos();
    if ns == 0 {
        return "0s".into();
    }
    fn frac(v: u128, digits: u32) -> String {
        let unit = 10u128.pow(digits);
        let (w, f) = (v / unit, v % unit);
        if f == 0 {
            return w.to_string();
        }
        let f = format!("{:0width$}", f, width = digits as usize);
        format!("{w}.{}", f.trim_end_matches('0'))
    }
    if ns < 1_000 {
        return format!("{ns}ns");
    }
    if ns < 1_000_000 {
        return format!("{}µs", frac(ns, 3));
    }
    if ns < 1_000_000_000 {
        return format!("{}ms", frac(ns, 6));
    }
    let secs = ns / 1_000_000_000;
    let sub = ns % 1_000_000_000;
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    let mut out = String::new();
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if h > 0 || m > 0 {
        out.push_str(&format!("{m}m"));
    }
    out.push_str(&frac(s * 1_000_000_000 + sub, 9));
    out.push('s');
    out
}

/// Maps a [`Cmd::max`] to Go's `int` convention (0 = default, negative = unlimited).
pub(crate) fn cmd_max(max: usize) -> i64 {
    if max > i64::MAX as usize {
        -1
    } else {
        max as i64
    }
}

/// Go `capped`: keeps the first `max` bytes and notes whether anything was cut.
pub(crate) struct Capped {
    pub buf: Vec<u8>,
    max: usize,
    pub cut: bool,
}

impl Capped {
    pub fn new(max: i64) -> Self {
        let max = match max {
            0 => DEFAULT_MAX as usize,
            m if m < 0 => usize::MAX,
            m => m as usize,
        };
        Capped {
            buf: Vec::new(),
            max,
            cut: false,
        }
    }

    pub fn write(&mut self, b: &[u8]) {
        let room = self.max.saturating_sub(self.buf.len());
        if room < b.len() {
            self.cut = true;
        }
        if room > 0 {
            self.buf.extend_from_slice(&b[..room.min(b.len())]);
        }
    }
}

/// Go `host.Tail`: keeps the last `max` bytes written.
pub struct Tail {
    b: Mutex<Vec<u8>>,
    max: usize,
}

impl Tail {
    pub fn new(max: usize) -> Self {
        Tail {
            b: Mutex::new(Vec::new()),
            max,
        }
    }

    pub fn write(&self, data: &[u8]) {
        let mut b = self.b.lock();
        b.extend_from_slice(data);
        if b.len() > self.max {
            let cut = b.len() - self.max;
            b.drain(..cut);
        }
    }

    pub fn string(&self) -> String {
        String::from_utf8_lossy(&self.b.lock()).into_owned()
    }

    pub fn is_empty(&self) -> bool {
        self.b.lock().is_empty()
    }
}

impl Default for Tail {
    fn default() -> Self {
        Tail::new(4096)
    }
}

impl std::fmt::Display for Tail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.string())
    }
}

/// Go `host.ReadLines`: calls `f` for every line of `r` without its `\n` / `\r\n`, skipping
/// lines longer than [`MAX_LINE`] while still delivering the lines after them.
pub fn read_lines<R: Read>(r: R, mut f: impl FnMut(&[u8])) {
    let mut br = BufReader::with_capacity(1 << 20, r);
    let mut line: Vec<u8> = Vec::new();
    let mut long = false;
    loop {
        let (newline, eof) = {
            let buf = match br.fill_buf() {
                Ok(b) => b,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => &[][..],
            };
            let eof = buf.is_empty();
            let (chunk, newline) = match buf.iter().position(|&c| c == b'\n') {
                Some(i) => (&buf[..=i], true),
                None => (buf, false),
            };
            if !long && line.len() + chunk.len() > MAX_LINE {
                long = true;
                line.clear();
            }
            if !long {
                line.extend_from_slice(chunk);
            }
            let n = chunk.len();
            br.consume(n);
            (newline, eof)
        };
        if !newline && !eof {
            continue;
        }
        if !long && (newline || !line.is_empty()) {
            let mut l = &line[..];
            l = l.strip_suffix(b"\n").unwrap_or(l);
            l = l.strip_suffix(b"\r").unwrap_or(l);
            f(l);
        }
        line.clear();
        long = false;
        if eof {
            return;
        }
    }
}

/// A process error kept so [`Proc::err`] can hand out a fresh [`HostError`] on every call.
#[derive(Debug, Clone)]
pub(crate) struct StoredErr {
    code: Option<i32>,
    text: String,
}

impl StoredErr {
    pub fn from_status(st: &Result<ExitStatus, String>) -> Option<StoredErr> {
        match st {
            Ok(s) if s.success() => None,
            Ok(s) => Some(StoredErr {
                code: s.code(),
                text: sysproc::exit_text(s),
            }),
            Err(e) => Some(StoredErr {
                code: None,
                text: e.clone(),
            }),
        }
    }

    pub fn code(&self) -> Option<i32> {
        self.code
    }

    pub fn to_error(&self) -> HostError {
        match self.code {
            Some(code) => HostError::Exit(ExitError {
                code,
                stderr: String::new(),
            }),
            None => HostError::Other(self.text.clone()),
        }
    }
}

/// Maps a spawn failure the way Go's `exec` reports it.
pub(crate) fn spawn_err(name: &str, e: io::Error) -> HostError {
    if e.kind() == io::ErrorKind::NotFound && !name.contains(std::path::MAIN_SEPARATOR) {
        return HostError::Other(format!(
            "exec: \"{name}\": executable file not found in $PATH"
        ));
    }
    if e.kind() == io::ErrorKind::NotFound {
        return HostError::NotExist(format!("fork/exec {name}: no such file or directory"));
    }
    HostError::Other(format!("fork/exec {name}: {e}"))
}

/// Go `fs.PathError` for a local file operation.
fn path_err(op: &str, path: &str, e: io::Error) -> HostError {
    if e.kind() == io::ErrorKind::NotFound {
        return HostError::NotExist(format!("{op} {path}: no such file or directory"));
    }
    HostError::Other(format!("{op} {path}: {e}"))
}

/// How a running command is stopped when its context ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CancelBy {
    /// Go `Cmd.Cancel = KillTree` (Local.Run).
    KillTree,
    /// Go's default `exec.CommandContext` cancel: `Process.Kill`.
    Kill,
}

pub(crate) struct ExecOpts<'a> {
    pub stdin: &'a [u8],
    /// Stdout cap, Go convention (0 = 64 MiB, negative = unlimited).
    pub max: i64,
    pub err_max: i64,
    /// Send stderr into the stdout buffer (Go `CombinedOutput`).
    pub merge: bool,
    pub cancel: CancelBy,
    /// Go `Cmd.WaitDelay`: how long to wait for output pipes after the process ended.
    pub wait_delay: Option<Duration>,
}

impl Default for ExecOpts<'_> {
    fn default() -> Self {
        ExecOpts {
            stdin: &[],
            max: 0,
            err_max: ERR_MAX,
            merge: false,
            cancel: CancelBy::Kill,
            wait_delay: None,
        }
    }
}

pub(crate) struct ExecOut {
    pub status: Result<ExitStatus, String>,
    pub out: Vec<u8>,
    pub err: Vec<u8>,
    pub cut: bool,
    /// Go `exec.ErrWaitDelay`: output pipes were still open after the wait delay.
    pub io_timeout: bool,
}

impl ExecOut {
    pub fn success(&self) -> bool {
        matches!(&self.status, Ok(s) if s.success())
    }

    pub fn code(&self) -> i32 {
        match &self.status {
            Ok(s) => sysproc::exit_code(s),
            Err(_) => -1,
        }
    }

    pub fn exited_nonzero(&self) -> bool {
        matches!(&self.status, Ok(s) if !s.success())
    }
}

fn spawn_reader<R: Read + Send + 'static>(
    mut r: R,
    sink: Arc<Mutex<Capped>>,
    done: Sender<()>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = vec![0u8; 32 << 10];
        loop {
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => sink.lock().write(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        drop(done);
    })
}

/// Runs `cmd` to completion with capped output, stopping it when `ctx` ends. The caller decides
/// what the outcome means; spawn errors are returned as is.
pub(crate) fn exec(ctx: &Ctx, mut cmd: Command, o: ExecOpts<'_>) -> io::Result<ExecOut> {
    cmd.stdin(if o.stdin.is_empty() {
        Stdio::null()
    } else {
        Stdio::piped()
    });
    let mut merged_reader = None;
    if o.merge {
        let (r, w) = io::pipe()?;
        cmd.stdout(w.try_clone()?);
        cmd.stderr(w);
        merged_reader = Some(r);
    } else {
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
    }
    let spawned = cmd.spawn();
    drop(cmd);
    let mut child = spawned?;

    let out = Arc::new(Mutex::new(Capped::new(if o.merge { -1 } else { o.max })));
    let err = Arc::new(Mutex::new(Capped::new(o.err_max)));
    let (io_tx, io_rx) = bounded::<()>(0);
    if let Some(r) = merged_reader {
        spawn_reader(r, out.clone(), io_tx.clone());
    } else {
        if let Some(r) = child.stdout.take() {
            spawn_reader(r, out.clone(), io_tx.clone());
        }
        if let Some(r) = child.stderr.take() {
            spawn_reader(r, err.clone(), io_tx.clone());
        }
    }
    drop(io_tx);
    if let Some(mut w) = child.stdin.take() {
        let data = o.stdin.to_vec();
        thread::spawn(move || {
            let _ = w.write_all(&data);
        });
    }

    let reaper = Reaper::new(child);
    let done = reaper.done();
    loop {
        if ctx.err().is_some() {
            match o.cancel {
                CancelBy::KillTree => {
                    reaper.with_live(|pid| sysproc::kill_tree(pid as i32));
                }
                CancelBy::Kill => reaper.kill(),
            }
            break;
        }
        let tick = ctx
            .remaining()
            .map_or(Duration::from_millis(20), |r| r.min(Duration::from_millis(20)));
        select! {
            recv(done) -> _ => break,
            default(tick) => {}
        }
    }
    let status = reaper.wait();
    let io_timeout = match o.wait_delay {
        None => {
            let _ = io_rx.recv();
            false
        }
        Some(d) => matches!(
            io_rx.recv_timeout(d),
            Err(crossbeam_channel::RecvTimeoutError::Timeout)
        ),
    };
    let (out_buf, cut) = {
        let mut g = out.lock();
        (std::mem::take(&mut g.buf), g.cut)
    };
    let err_buf = std::mem::take(&mut err.lock().buf);
    Ok(ExecOut {
        status,
        out: out_buf,
        err: err_buf,
        cut,
        io_timeout,
    })
}

/// Applies Go-style `KEY=value` additions on top of the inherited environment.
pub(crate) fn apply_env<S: AsRef<str>>(cmd: &mut Command, env: &[S]) {
    for kv in env {
        if let Some((k, v)) = kv.as_ref().split_once('=') {
            cmd.env(k, v);
        }
    }
}

/// A receiver that disconnects when the paired sender is dropped (Go's `close(done)`).
pub(crate) fn closer() -> (Mutex<Option<Sender<()>>>, Receiver<()>) {
    let (tx, rx) = bounded::<()>(0);
    (Mutex::new(Some(tx)), rx)
}

/// Whether a closed-channel receiver has been closed.
pub(crate) fn is_closed(rx: &Receiver<()>) -> bool {
    matches!(
        rx.try_recv(),
        Err(crossbeam_channel::TryRecvError::Disconnected)
    )
}

/// Go `resolve`: finds `name` on the `PATH` given in `env`, if any.
pub(crate) fn resolve<S: AsRef<str>>(name: &str, env: &[S]) -> String {
    if name.contains(std::path::MAIN_SEPARATOR) {
        return name.to_string();
    }
    let mut path = "";
    for kv in env {
        if let Some(v) = kv.as_ref().strip_prefix("PATH=") {
            path = v;
        }
    }
    if path.is_empty() {
        return name.to_string();
    }
    for dir in std::env::split_paths(path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let p = dir.join(name);
        if sysproc::is_executable(&p) {
            return p.to_string_lossy().into_owned();
        }
    }
    name.to_string()
}

pub(crate) fn random_u32() -> u32 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u32(std::process::id());
    h.finish() as u32
}

fn go_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    }
}

fn go_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        "powerpc64" => "ppc64",
        arch => arch,
    }
}

fn home_dir() -> String {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(key).unwrap_or_default()
}

/// Go `os.UserConfigDir`.
fn user_config_dir(home: &str) -> String {
    if cfg!(windows) {
        return std::env::var("AppData").unwrap_or_default();
    }
    if cfg!(target_os = "macos") {
        if home.is_empty() {
            return String::new();
        }
        return format!("{home}/Library/Application Support");
    }
    match std::env::var("XDG_CONFIG_HOME") {
        Ok(d) if Path::new(&d).is_absolute() => d,
        _ if home.is_empty() => String::new(),
        _ => format!("{home}/.config"),
    }
}

// ---------------------------------------------------------------------------------------------
// Local process
// ---------------------------------------------------------------------------------------------

struct LocalProc {
    reaper: Arc<Reaper>,
    stdin: Mutex<Option<ChildStdin>>,
    stderr: Arc<Tail>,
    done: Receiver<()>,
    err: Mutex<Option<StoredErr>>,
}

impl Proc for LocalProc {
    fn write(&self, line: &[u8]) -> HostResult<()> {
        let mut g = self.stdin.lock();
        let Some(w) = g.as_mut() else {
            return Err(HostError::Other("write |1: file already closed".into()));
        };
        w.write_all(line)
            .map_err(|e| HostError::Other(format!("write |1: {e}")))
    }

    fn close_input(&self) -> HostResult<()> {
        self.stdin.lock().take();
        Ok(())
    }

    fn done(&self) -> Receiver<()> {
        self.done.clone()
    }

    fn err(&self) -> Option<HostError> {
        let _ = self.done.recv();
        self.err.lock().as_ref().map(StoredErr::to_error)
    }

    fn stderr(&self) -> String {
        self.stderr.string()
    }

    fn kill(&self) {
        self.reaper
            .with_live(|pid| sysproc::kill_tree(pid as i32));
    }

    fn pid(&self) -> i32 {
        self.reaper.pid() as i32
    }

    fn lost(&self) -> bool {
        false
    }
}

impl Host for Local {
    fn name(&self) -> &str {
        ""
    }

    fn is_local(&self) -> bool {
        true
    }

    fn state(&self) -> State {
        State::Connected
    }

    fn info(&self, _: &Ctx) -> HostResult<Info> {
        let home = home_dir();
        let mut data = user_config_dir(&home);
        if go_os() == "linux" {
            data = format!("{home}/.local/share");
            if let Ok(d) = std::env::var("XDG_DATA_HOME") {
                if Path::new(&d).is_absolute() {
                    data = d;
                }
            }
        }
        Ok(Info {
            os: go_os().into(),
            arch: go_arch().into(),
            home,
            temp: std::env::temp_dir().to_string_lossy().into_owned(),
            data,
            cores: sysproc::num_cpu(),
            shell: std::env::var("SHELL").unwrap_or_default(),
            path: std::env::var("PATH").unwrap_or_default(),
            env: Vec::new(),
        })
    }

    fn run(&self, ctx: &Ctx, c: Cmd) -> HostResult<CmdResult> {
        if c.argv.is_empty() {
            return Err(HostError::Other("empty command".into()));
        }
        let ctx = if c.timeout > Duration::ZERO {
            ctx.with_timeout(c.timeout)
        } else {
            ctx.clone()
        };
        let name = resolve(&c.argv[0], &c.env);
        let mut cmd = Command::new(&name);
        cmd.args(&c.argv[1..]);
        if !c.dir.is_empty() {
            cmd.current_dir(&c.dir);
        }
        apply_env(&mut cmd, &c.env);
        let o = exec(
            &ctx,
            cmd,
            ExecOpts {
                stdin: &c.stdin,
                max: cmd_max(c.max),
                cancel: CancelBy::KillTree,
                wait_delay: Some(WAIT_DELAY),
                ..Default::default()
            },
        )
        .map_err(|e| spawn_err(&name, e))?;
        if o.success() && !o.io_timeout {
            return Ok(CmdResult {
                out: o.out,
                err: o.err,
                code: 0,
                cut: o.cut,
            });
        }
        if o.exited_nonzero() && ctx.err().is_none() {
            let code = o.code();
            return Ok(CmdResult {
                out: o.out,
                err: o.err,
                code,
                cut: o.cut,
            });
        }
        if let Some(e) = ctx.err() {
            return Err(e);
        }
        if o.io_timeout {
            return Err(HostError::Other(
                "exec: WaitDelay expired before I/O complete".into(),
            ));
        }
        match o.status {
            Err(e) => Err(HostError::Other(e)),
            Ok(_) => Err(HostError::Other("command failed".into())),
        }
    }

    fn start(
        &self,
        s: Spec,
        on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    ) -> HostResult<Arc<dyn Proc>> {
        if s.argv.is_empty() {
            return Err(HostError::Other("empty command".into()));
        }
        let name = resolve(&s.argv[0], &s.env);
        let mut cmd = Command::new(&name);
        cmd.args(&s.argv[1..]);
        if !s.dir.is_empty() {
            cmd.current_dir(&s.dir);
        }
        apply_env(&mut cmd, &s.env);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = match &self.starter {
            Some(start) => start(&mut cmd, s.low),
            None => sysproc::start_process(&mut cmd, s.low),
        }
        .map_err(|e| spawn_err(&name, e))?;
        drop(cmd);
        start_streaming(child, on_line, self.reaped.clone())
    }

    fn read_file(&self, _: &Ctx, path: &str, max: i64) -> HostResult<Vec<u8>> {
        let f = File::open(path).map_err(|e| path_err("open", path, e))?;
        let mut b = Vec::new();
        let r = if max <= 0 {
            (&f).read_to_end(&mut b)
        } else {
            f.take(max as u64).read_to_end(&mut b)
        };
        r.map_err(|e| path_err("read", path, e))?;
        Ok(b)
    }

    fn write_file(&self, _: &Ctx, path: &str, data: &[u8], mode: u32) -> HostResult<()> {
        let mut o = OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(mode & 0o7777);
        }
        #[cfg(not(unix))]
        let _ = mode;
        let mut f = o.open(path).map_err(|e| path_err("open", path, e))?;
        f.write_all(data).map_err(|e| path_err("write", path, e))
    }

    fn stat(&self, _: &Ctx, path: &str) -> HostResult<FileInfo> {
        let st = fs::metadata(path).map_err(|e| path_err("stat", path, e))?;
        Ok(FileInfo {
            dir: st.is_dir(),
            size: st.len() as i64,
            mod_time: st.modified().unwrap_or(std::time::UNIX_EPOCH),
        })
    }

    fn remove(&self, _: &Ctx, path: &str) -> HostResult<()> {
        let e1 = match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        match fs::remove_dir(path) {
            Ok(()) => Ok(()),
            Err(e2) => {
                #[cfg(unix)]
                if e2.raw_os_error() != Some(libc::ENOTDIR) {
                    return Err(path_err("remove", path, e2));
                }
                #[cfg(not(unix))]
                let _ = e2;
                Err(path_err("remove", path, e1))
            }
        }
    }

    fn remove_all(&self, _: &Ctx, path: &str) -> HostResult<()> {
        let st = match fs::symlink_metadata(path) {
            Ok(st) => st,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(path_err("unlinkat", path, e)),
        };
        let r = if st.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        match r {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(path_err("unlinkat", path, e)),
            _ => Ok(()),
        }
    }

    fn mkdir_all(&self, _: &Ctx, path: &str, mode: u32) -> HostResult<()> {
        let mut b = fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(mode & 0o7777);
        }
        #[cfg(not(unix))]
        let _ = mode;
        b.create(path).map_err(|e| path_err("mkdir", path, e))
    }

    fn real_path(&self, _: &Ctx, path: &str) -> HostResult<String> {
        let real = fs::canonicalize(path).map_err(|e| path_err("lstat", path, e))?;
        if Path::new(path).is_relative() {
            if let Ok(cwd) = std::env::current_dir().and_then(fs::canonicalize) {
                if let Ok(rel) = real.strip_prefix(&cwd) {
                    let rel = rel.to_string_lossy().into_owned();
                    return Ok(if rel.is_empty() { ".".into() } else { rel });
                }
            }
        }
        Ok(real.to_string_lossy().into_owned())
    }

    fn copy_file(&self, _: &Ctx, src: &str, dst: &str) -> HostResult<()> {
        let mut input = File::open(src).map_err(|e| path_err("open", src, e))?;
        let st = input.metadata().map_err(|e| path_err("stat", src, e))?;
        let mut o = OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut out = o.open(dst).map_err(|e| path_err("open", dst, e))?;
        io::copy(&mut input, &mut out).map_err(|e| path_err("write", dst, e))?;
        if let Ok(m) = st.modified() {
            out.set_times(fs::FileTimes::new().set_accessed(m).set_modified(m))
                .map_err(|e| path_err("chtimes", dst, e))?;
        }
        Ok(())
    }

    fn temp_file(&self, _: &Ctx, prefix: &str) -> HostResult<String> {
        let dir = std::env::temp_dir();
        for _ in 0..10_000 {
            let p: PathBuf = dir.join(format!("{prefix}{}", random_u32()));
            let mut o = OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            match o.open(&p) {
                Ok(_) => return Ok(p.to_string_lossy().into_owned()),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(path_err("open", &p.to_string_lossy(), e));
                }
            }
        }
        Err(HostError::Other(format!(
            "pattern {prefix}*: too many attempts to create a temp file"
        )))
    }

    fn read_at(&self, _: &Ctx, path: &str, off: i64, n: usize) -> HostResult<Vec<u8>> {
        let f = File::open(path).map_err(|e| path_err("open", path, e))?;
        let mut b = vec![0u8; n];
        let mut k = 0;
        while k < n {
            #[cfg(unix)]
            let r = {
                use std::os::unix::fs::FileExt;
                f.read_at(&mut b[k..], off as u64 + k as u64)
            };
            #[cfg(not(unix))]
            let r = {
                use std::io::{Seek, SeekFrom};
                let mut g = &f;
                g.seek(SeekFrom::Start(off as u64 + k as u64))
                    .and_then(|_| g.read(&mut b[k..]))
            };
            match r {
                Ok(0) => break,
                Ok(m) => k += m,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(path_err("read", path, e)),
            }
        }
        b.truncate(k);
        Ok(b)
    }

    fn append(&self, _: &Ctx, path: &str, data: &[u8]) -> HostResult<()> {
        let mut o = OpenOptions::new();
        o.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(path).map_err(|e| path_err("open", path, e))?;
        f.write_all(data).map_err(|e| path_err("write", path, e))
    }

    fn load(&self, _: &Ctx) -> HostResult<Load> {
        Ok(sysproc::read_load())
    }

    fn usage(&self, _: &Ctx, pids: &[i32]) -> HostResult<HashMap<i32, Usage>> {
        let procs = sysproc::read_procs();
        Ok(pids
            .iter()
            .map(|&pid| (pid, sysproc::tree_usage(&procs, pid)))
            .collect())
    }

    fn relay(&self, _: &Ctx, port: u16) -> HostResult<u16> {
        Ok(port)
    }
}

/// Streams a started child's stdout lines to `on_line`, keeps the tail of its stderr and reaps it.
fn start_streaming(
    mut child: Child,
    on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    reaped: Option<Reaped>,
) -> HostResult<Arc<dyn Proc>> {
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let tail = Arc::new(Tail::new(4096));
    let err_thread = stderr.map(|mut r| {
        let tail = tail.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match r.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => tail.write(&buf[..n]),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })
    });
    let reaper = Reaper::new(child);
    let (done_tx, done_rx) = bounded::<()>(0);
    let p = Arc::new(LocalProc {
        reaper: reaper.clone(),
        stdin: Mutex::new(stdin),
        stderr: tail,
        done: done_rx,
        err: Mutex::new(None),
    });
    let q = p.clone();
    thread::spawn(move || {
        if let Some(out) = stdout {
            read_lines(out, |l| on_line(l));
        }
        if let Some(t) = err_thread {
            let _ = t.join();
        }
        let st = reaper.wait();
        *q.err.lock() = StoredErr::from_status(&st);
        if let Some(f) = reaped {
            f(reaper.pid() as i32);
        }
        drop(done_tx);
    });
    Ok(p)
}

// ---------------------------------------------------------------------------------------------
// Pipes to helpers (Go app `startPipe`), used to dial a helper's stdio over SSH or Docker
// ---------------------------------------------------------------------------------------------

/// A running command whose stdin and stdout form a byte stream (Go `cmdPipe`), e.g.
/// `ssh … -- exec helper connect dir` from [`crate::SSH::dial_stdio`].
pub struct Pipe {
    reaper: Arc<Reaper>,
    stdin: Mutex<Option<ChildStdin>>,
    stdout: Mutex<ChildStdout>,
    stderr: Arc<Tail>,
}

/// Go `startPipe`: starts `argv` with piped stdin/stdout and the tail of stderr kept.
pub fn start_pipe<S: AsRef<str>>(argv: &[S]) -> io::Result<Pipe> {
    let Some(first) = argv.first() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
    };
    let mut cmd = Command::new(first.as_ref());
    cmd.args(argv[1..].iter().map(|a| a.as_ref()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("piped stdout");
    let tail = Arc::new(Tail::new(4096));
    if let Some(mut r) = child.stderr.take() {
        let tail = tail.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                tail.write(&buf[..n]);
            }
        });
    }
    Ok(Pipe {
        reaper: Reaper::new(child),
        stdin: Mutex::new(stdin),
        stdout: Mutex::new(stdout),
        stderr: tail,
    })
}

impl Pipe {
    pub fn pid(&self) -> u32 {
        self.reaper.pid()
    }

    /// The last 4 KiB the command wrote to stderr.
    pub fn stderr(&self) -> String {
        self.stderr.string()
    }

    /// Disconnects when the command has ended.
    pub fn done(&self) -> Receiver<()> {
        self.reaper.done()
    }

    pub fn read(&self, b: &mut [u8]) -> io::Result<usize> {
        self.stdout.lock().read(b)
    }

    pub fn write(&self, b: &[u8]) -> io::Result<usize> {
        match self.stdin.lock().as_mut() {
            Some(w) => w.write(b),
            None => Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed")),
        }
    }

    /// Closes stdin, ends the command and waits for it.
    pub fn close(&self) -> io::Result<()> {
        self.stdin.lock().take();
        self.reaper.kill();
        let _ = self.reaper.wait();
        Ok(())
    }
}

impl Read for &Pipe {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        Pipe::read(self, b)
    }
}

impl Write for &Pipe {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        Pipe::write(self, b)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        self.stdin.lock().take();
        self.reaper.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn ctx() -> Ctx {
        Ctx::background()
    }

    // local_test.go
    #[test]
    fn an_overlong_line_is_skipped_and_the_lines_after_it_still_arrive() {
        let poetry = b"vogon".repeat((64 << 20) / 5 + 1);
        let input = io::Cursor::new(b"arthur\r\n\n".to_vec())
            .chain(io::Cursor::new(poetry))
            .chain(io::Cursor::new(b"\nford\nzaphod".to_vec()));
        let mut got = Vec::new();
        read_lines(input, |b| {
            got.push(String::from_utf8_lossy(&b[..b.len().min(20)]).into_owned())
        });
        assert_eq!(got, vec!["arthur", "", "ford", "zaphod"]);
    }

    // ssh_test.go: TestATimedCommandEndsAtItsTimeoutEvenWithChildren
    #[test]
    fn a_timed_command_ends_at_its_timeout_even_with_children() {
        let start = Instant::now();
        let r = Local::new().run(
            &ctx(),
            Cmd {
                argv: vec!["sh".into(), "-c".into(), "sleep 20 & sleep 30".into()],
                timeout: Duration::from_secs(1),
                ..Default::default()
            },
        );
        let d = start.elapsed();
        assert!(d < Duration::from_secs(5), "a 1 s command took {d:?} ({r:?})");
        assert!(r.unwrap_err().is_deadline_exceeded());
    }

    #[test]
    fn run_passes_stdin_env_dir_and_codes() {
        let dir = tempfile::tempdir().unwrap();
        let real = fs::canonicalize(dir.path()).unwrap();
        let r = Local::new()
            .run(
                &ctx(),
                Cmd {
                    argv: vec![
                        "sh".into(),
                        "-c".into(),
                        r#"printf '%s|%s|' "$FOO" "$(pwd -P)"; cat; echo oops >&2; exit 3"#
                            .into(),
                    ],
                    dir: dir.path().to_string_lossy().into(),
                    env: vec!["FOO=a b".into()],
                    stdin: b"in".to_vec(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(r.code, 3);
        assert_eq!(
            String::from_utf8_lossy(&r.out),
            format!("a b|{}|in", real.display())
        );
        assert_eq!(String::from_utf8_lossy(&r.err), "oops\n");
        let e = crate::types::output(
            &ctx(),
            &Local::new(),
            Cmd {
                argv: vec!["sh".into(), "-c".into(), "echo bad >&2; exit 2".into()],
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(e.to_string(), "bad");
    }

    #[test]
    fn run_cuts_output_at_max_and_reports_missing_programs() {
        let r = Local::new()
            .run(
                &ctx(),
                Cmd {
                    argv: vec!["sh".into(), "-c".into(), "printf 0123456789".into()],
                    max: 4,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(r.out, b"0123");
        assert!(r.cut);
        let e = Local::new()
            .run(
                &ctx(),
                Cmd {
                    argv: vec!["no-such-program-xyz".into()],
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(e.to_string().contains("executable file not found"), "{e}");
        assert!(Local::new().run(&ctx(), Cmd::default()).is_err());
    }

    #[test]
    fn a_canceled_context_stops_a_command() {
        let (c, cancel) = ctx().with_cancel();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            cancel.cancel();
        });
        let start = Instant::now();
        let e = Local::new()
            .run(
                &c,
                Cmd {
                    argv: vec!["sleep".into(), "30".into()],
                    ..Default::default()
                },
            )
            .unwrap_err();
        t.join().unwrap();
        assert!(matches!(e, HostError::Canceled), "{e:?}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn resolve_uses_the_path_from_the_command_env() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("mytool");
        fs::write(&p, "#!/bin/sh\necho mine\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let env = vec![format!("PATH={}", dir.path().display())];
        assert_eq!(resolve("mytool", &env), p.to_string_lossy());
        assert_eq!(resolve("mytool", &Vec::<String>::new()), "mytool");
        assert_eq!(resolve("/bin/sh", &env), "/bin/sh");
        let r = Local::new()
            .run(
                &ctx(),
                Cmd {
                    argv: vec!["mytool".into()],
                    env,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(r.out, b"mine\n");
    }

    #[test]
    fn a_started_process_streams_lines_and_keeps_stderr() {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let l2 = lines.clone();
        let reaped = Arc::new(Mutex::new(0));
        let r2 = reaped.clone();
        let local = Local {
            starter: None,
            reaped: Some(Arc::new(move |pid| *r2.lock() = pid)),
        };
        let p = local
            .start(
                Spec {
                    argv: vec![
                        "sh".into(),
                        "-c".into(),
                        r#"while read l; do echo "got $l"; done; echo warn >&2; echo bye; exit 4"#
                            .into(),
                    ],
                    low: true,
                    ..Default::default()
                },
                Box::new(move |b| l2.lock().push(String::from_utf8_lossy(b).into())),
            )
            .unwrap();
        assert!(p.pid() > 0);
        p.write(b"one\n").unwrap();
        p.close_input().unwrap();
        assert!(p.write(b"x\n").is_err());
        let done = p.done();
        select! {
            recv(done) -> _ => {},
            default(Duration::from_secs(10)) => panic!("process did not end"),
        }
        assert_eq!(*lines.lock(), vec!["got one", "bye"]);
        assert_eq!(p.stderr(), "warn\n");
        match p.err() {
            Some(HostError::Exit(e)) => assert_eq!(e.code, 4),
            e => panic!("err {e:?}"),
        }
        assert_eq!(*reaped.lock(), p.pid());
        assert!(!p.lost());
    }

    #[test]
    fn killing_a_started_process_ends_its_children() {
        let p = Local::new()
            .start(
                Spec {
                    argv: vec!["sh".into(), "-c".into(), "sleep 60 & cat".into()],
                    ..Default::default()
                },
                Box::new(|_| {}),
            )
            .unwrap();
        thread::sleep(Duration::from_millis(300));
        let start = Instant::now();
        p.kill();
        let _ = p.done().recv();
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(p.err().is_some());
    }

    #[test]
    fn file_operations_behave_like_go_os() {
        let h = Local::new();
        let c = ctx();
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_string_lossy().into_owned();
        let f = format!("{d}/a/b/f.txt");
        h.mkdir_all(&c, &format!("{d}/a/b"), 0o755).unwrap();
        h.write_file(&c, &f, b"hello world", 0o600).unwrap();
        assert_eq!(h.read_file(&c, &f, 5).unwrap(), b"hello");
        assert_eq!(h.read_file(&c, &f, 0).unwrap(), b"hello world");
        assert_eq!(h.read_at(&c, &f, 6, 100).unwrap(), b"world");
        assert_eq!(h.read_at(&c, &f, 100, 5).unwrap(), b"");
        h.append(&c, &f, b"!").unwrap();
        let st = h.stat(&c, &f).unwrap();
        assert_eq!((st.dir, st.size), (false, 12));
        assert!(h.stat(&c, &format!("{d}/a")).unwrap().dir);
        assert!(h.stat(&c, &format!("{d}/nope")).unwrap_err().is_not_exist());
        assert!(h.read_file(&c, &format!("{d}/nope"), 0).unwrap_err().is_not_exist());

        let old = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let cp = format!("{d}/copy");
        h.copy_file(&c, &f, &cp).unwrap();
        assert_eq!(fs::read(&cp).unwrap(), b"hello world!");
        assert_eq!(h.stat(&c, &cp).unwrap().mod_time, old);

        let real = h.real_path(&c, &f).unwrap();
        assert_eq!(PathBuf::from(&real), fs::canonicalize(&f).unwrap());

        h.remove(&c, &cp).unwrap();
        assert!(h.remove(&c, &cp).unwrap_err().is_not_exist());
        h.mkdir_all(&c, &format!("{d}/empty"), 0o700).unwrap();
        h.remove(&c, &format!("{d}/empty")).unwrap();
        assert!(h.remove(&c, &format!("{d}/a")).is_err());
        h.remove_all(&c, &format!("{d}/a")).unwrap();
        h.remove_all(&c, &format!("{d}/a")).unwrap();
        assert!(!Path::new(&format!("{d}/a")).exists());

        let t = h.temp_file(&c, "sbtest-").unwrap();
        assert!(Path::new(&t)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("sbtest-"));
        assert_eq!(fs::read(&t).unwrap(), b"");
        h.remove(&c, &t).unwrap();
    }

    #[test]
    fn info_load_usage_and_relay_describe_this_machine() {
        let h = Local::new();
        let info = h.info(&ctx()).unwrap();
        assert!(!info.home.is_empty());
        assert!(info.cores >= 1);
        assert!(["darwin", "linux", "windows", "freebsd"].contains(&info.os.as_str()));
        assert!(h.load(&ctx()).unwrap().cores >= 1);
        let me = std::process::id() as i32;
        let u = h.usage(&ctx(), &[me, -5]).unwrap();
        assert!(u[&me].rss > 0);
        assert_eq!(u[&-5], Usage::default());
        assert_eq!(h.relay(&ctx(), 4242).unwrap(), 4242);
        assert!(h.is_local());
        assert_eq!(h.state(), State::Connected);
    }

    #[test]
    fn tail_keeps_the_end_and_capped_keeps_the_start() {
        let t = Tail::new(4);
        t.write(b"abc");
        t.write(b"def");
        assert_eq!(t.string(), "cdef");
        let mut c = Capped::new(3);
        c.write(b"ab");
        c.write(b"cd");
        assert_eq!((c.buf.as_slice(), c.cut), (&b"abc"[..], true));
        let mut u = Capped::new(-1);
        u.write(&[0; 10]);
        assert!(!u.cut);
    }

    #[test]
    fn durations_print_like_go() {
        assert_eq!(go_duration(Duration::from_secs(120)), "2m0s");
        assert_eq!(go_duration(Duration::from_secs(20)), "20s");
        assert_eq!(go_duration(Duration::from_secs(1800)), "30m0s");
        assert_eq!(go_duration(Duration::from_secs(3600)), "1h0m0s");
        assert_eq!(go_duration(Duration::from_millis(1500)), "1.5s");
        assert_eq!(go_duration(Duration::from_millis(150)), "150ms");
        assert_eq!(go_duration(Duration::from_micros(2)), "2µs");
        assert_eq!(go_duration(Duration::ZERO), "0s");
    }

    #[test]
    fn a_pipe_carries_bytes_both_ways() {
        let p = start_pipe(&["sh", "-c", "read l; echo \"got $l\"; echo err >&2"]).unwrap();
        (&p).write_all(b"hi\n").unwrap();
        let mut out = String::new();
        (&p).read_to_string(&mut out).unwrap();
        assert_eq!(out, "got hi\n");
        let _ = p.done().recv();
        thread::sleep(Duration::from_millis(50));
        assert_eq!(p.stderr(), "err\n");
        p.close().unwrap();
    }
}
