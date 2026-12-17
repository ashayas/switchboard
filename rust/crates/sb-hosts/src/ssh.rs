//! A machine reached over OpenSSH (port of `host/ssh.go`).
//!
//! One `ssh -N -o ControlMaster=yes` master per host carries every command through connection
//! sharing; [`SSH::begin`] keeps it up with backoff, an optional wake command (to start a
//! Codespace or Coder workspace first) and idle suspension. Codespaces and Coder workspaces are
//! plain [`SSH`] hosts built from the `ssh_config` their CLIs print (`-F <file>` in `opts`),
//! with [`SSH::set_wake`] and [`SSH::set_explain`] describing why they cannot be reached.
//! With [`SSH::set_direct`] (the Windows default) every command is its own ssh connection.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use crossbeam_channel::{bounded, select, Receiver, Sender};
use parking_lot::Mutex;

use crate::local::{
    closer, cmd_max, exec, go_duration, is_closed, random_u32, read_lines, spawn_err, start_pipe,
    CancelBy, ExecOpts, Pipe, StoredErr, Tail,
};
use crate::quote::{env_file, exec_line, line, login_env, quote, wrap};
use crate::redact::redact;
use crate::sysproc::{self, Reaper};
use crate::types::{
    Closer, Cmd, CmdResult, Ctx, FileInfo, Host, HostError, HostResult, Info, Load, Proc, Spec,
    State, Usage, Watcher, IDLE_REASON,
};

static DIRECT_DEFAULT: AtomicBool = AtomicBool::new(cfg!(windows));

/// Go `host.DirectDefault`: whether new hosts skip connection sharing.
pub fn direct_default() -> bool {
    DIRECT_DEFAULT.load(Ordering::SeqCst)
}

/// Sets Go `host.DirectDefault` for hosts created afterwards.
pub fn set_direct_default(direct: bool) {
    DIRECT_DEFAULT.store(direct, Ordering::SeqCst);
}

type StateFn = Arc<dyn Fn(State) + Send + Sync>;
type ExplainFn = Arc<dyn Fn() -> String + Send + Sync>;

struct Master {
    reaper: Arc<Reaper>,
    /// Disconnects once the master has exited and its stderr has been read (Go `masterDone`).
    done: Receiver<()>,
}

#[derive(Default)]
struct Inner {
    ctl_dir: String,
    ctl_tag: String,
    wake: String,
    direct: bool,
    explain: Option<ExplainFn>,
    state: State,
    info: Option<Info>,
    master: Option<Master>,
    relays: HashMap<u16, u16>,
    watchers: Vec<StateFn>,
    closed: bool,
    suspended: bool,
    last_err: String,
    env_file: String,
    started: bool,
}

/// Go `host.SSH`.
pub struct SSH {
    name: String,
    target: String,
    opts: Vec<String>,
    me: Weak<SSH>,
    inner: Mutex<Inner>,
    retry_tx: Sender<()>,
    retry_rx: Receiver<()>,
}

const INFO_MARK: &str = "__switchboard_info__";
const PATH_MARK: &str = "__switchboard_path__";
const ENV_MARK: &str = "__switchboard_env__";
const PID_MARK: &str = "__switchboard_pid__ ";

macro_rules! info_mark {
    () => {
        "__switchboard_info__"
    };
}
macro_rules! path_mark {
    () => {
        "__switchboard_path__"
    };
}
macro_rules! env_mark {
    () => {
        "__switchboard_env__"
    };
}

/// Go `probeScript`: OS, arch, home, temp, cores, shell, data folder and the login environment.
pub(crate) const PROBE_SCRIPT: &str = concat!(
    "printf '%s\\n' ",
    info_mark!(),
    r##"
uname -s; uname -m
printf '%s\n' "$HOME"
printf '%s\n' "${TMPDIR:-/tmp}"
getconf _NPROCESSORS_ONLN 2>/dev/null || nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 1
printf '%s\n' "${SHELL:-/bin/sh}"
printf '%s\n' "${XDG_DATA_HOME:-}"
e=$("${SHELL:-/bin/sh}" -ilc 'printf ""##,
    env_mark!(),
    r##""; env | base64 | tr -d "\n"; printf ""##,
    env_mark!(),
    r##""' </dev/null 2>/dev/null)
case "$e" in
*"##,
    env_mark!(),
    "*",
    env_mark!(),
    r##"*) printf '%s\n' "$e" ;;
*)
    p=$("${SHELL:-/bin/sh}" -ilc 'printf ""##,
    path_mark!(),
    "%s",
    path_mark!(),
    r##"" "$PATH"' </dev/null 2>/dev/null)
    case "$p" in *"##,
    path_mark!(),
    r##"*) ;; *) p=$("${SHELL:-/bin/sh}" -lc 'env' </dev/null 2>/dev/null | sed -n 's/^PATH=\(.*\)$/"##,
    path_mark!(),
    r"\1",
    path_mark!(),
    r##"/p') ;; esac
    printf '%s\n' "$p" ;;
esac
"##
);

/// Go `loadScript`.
const LOAD_SCRIPT: &str = r"getconf _NPROCESSORS_ONLN 2>/dev/null || nproc 2>/dev/null || sysctl -n hw.ncpu
if [ -r /proc/loadavg ]; then
echo __proc__; cat /proc/loadavg; echo __mem__; cat /proc/meminfo
else
echo __sysctl__; sysctl -n vm.loadavg; echo __lvl__; sysctl -n kern.memorystatus_level; echo __pr__; sysctl -n kern.memorystatus_vm_pressure_level; echo __sw__; sysctl -n vm.swapusage
fi
";

const KILL_TREE_SCRIPT: &str = r#"tree() { echo "$1"; for c in $(ps -A -o pid=,ppid= | awk -v p="$1" '$2==p{print $1}'); do tree "$c"; done; }
ps=$(tree {PID})
kill -TERM $ps 2>/dev/null
i=0; while [ $i -lt 20 ]; do alive=; for x in $ps; do kill -0 "$x" 2>/dev/null && alive=1; done; [ -z "$alive" ] && exit 0; sleep 0.1; i=$((i+1)); done
kill -KILL $ps 2>/dev/null
exit 0
"#;

/// Go `killTreeScript`: ends a remote process and all its descendants.
pub(crate) fn kill_tree_script(pid: i32) -> String {
    KILL_TREE_SCRIPT.replace("{PID}", &pid.to_string())
}

/// Go `host.RemoteCommand`: a command line any login shell (even csh or fish) runs as sh would.
pub fn remote_command(script: &str) -> String {
    let plain = script
        .chars()
        .all(|r| r.is_ascii_alphanumeric() || " -_./:@%+,".contains(r));
    if plain {
        return script.to_string();
    }
    format!("sh -c {}", quote(script))
}

/// Go `host.ControlDir`: the private folder for connection-sharing sockets.
pub fn control_dir() -> io::Result<String> {
    #[cfg(unix)]
    let uid = unsafe { libc::getuid() };
    #[cfg(not(unix))]
    let uid = 0;
    let dir = format!("/tmp/switchboard-{uid}");
    let mut b = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    if let Err(e) = b.create(&dir) {
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e);
        }
    }
    let st = fs::symlink_metadata(&dir)?;
    #[cfg(unix)]
    let private = {
        use std::os::unix::fs::PermissionsExt;
        st.permissions().mode() & 0o777 == 0o700
    };
    #[cfg(not(unix))]
    let private = true;
    if !st.is_dir() || !private {
        return Err(io::Error::other(format!("{dir} is not a private folder")));
    }
    if !sysproc::owned_by_me(&st) {
        return Err(io::Error::other(format!("{dir} belongs to another user")));
    }
    Ok(dir)
}

/// Go `host.SSHFailure`: a plain explanation of why ssh could not connect.
pub fn ssh_failure(stderr: &str) -> String {
    let stderr = redact(stderr);
    let low = stderr.to_lowercase();
    if low.contains("host key verification failed") || low.contains("no matching host key") {
        return "the host key is not known. Connect once in a terminal with ssh to accept it".into();
    }
    if low.contains("permission denied") {
        return "ssh could not sign in without asking. Connect once in a terminal, or load the key into ssh-agent".into();
    }
    if low.contains("tailscale") || low.contains("check mode") {
        return "Tailscale wants a fresh check. Connect once in a terminal".into();
    }
    if low.contains("could not resolve") {
        return "the host name does not resolve".into();
    }
    if low.contains("connection refused") {
        return "the host refused the connection".into();
    }
    if low.contains("timed out") {
        return "the connection timed out".into();
    }
    let l = last_line(&stderr);
    let l = l.trim();
    if !l.is_empty() {
        return l.to_string();
    }
    "ssh could not connect".into()
}

fn last_line(s: &str) -> &str {
    let s = s.trim();
    match s.rfind('\n') {
        Some(i) => &s[i + 1..],
        None => s,
    }
}

/// Go `firstLine`: the first line of `s`, or the error text when `s` is empty.
pub(crate) fn first_line(s: &str, err: Option<&str>) -> String {
    let mut s = s.trim();
    if let Some(i) = s.find('\n') {
        s = &s[..i];
    }
    if s.is_empty() {
        if let Some(e) = err {
            return e.to_string();
        }
    }
    s.to_string()
}

/// Go `parseProbe`.
pub(crate) fn parse_probe(out: &str) -> HostResult<Info> {
    let marker = format!("{INFO_MARK}\n");
    let Some(i) = out.find(&marker) else {
        return Err(HostError::Other("the host did not answer the probe".into()));
    };
    let rest = &out[i + marker.len()..];
    let lines: Vec<&str> = rest.split('\n').collect();
    if lines.len() < 8 {
        return Err(HostError::Other("the host's probe answer was short".into()));
    }
    let mut info = Info {
        os: lines[0].trim().to_lowercase(),
        arch: lines[1].trim().to_string(),
        home: lines[2].to_string(),
        temp: lines[3].trim_end_matches('/').to_string(),
        shell: lines[5].to_string(),
        cores: lines[4].trim().parse().unwrap_or(0),
        ..Default::default()
    };
    if info.cores < 1 {
        info.cores = 1;
    }
    match info.arch.as_str() {
        "x86_64" => info.arch = "amd64".into(),
        "aarch64" => info.arch = "arm64".into(),
        _ => {}
    }
    info.data = if info.os == "darwin" {
        format!("{}/Library/Application Support", info.home)
    } else if lines[6].starts_with('/') {
        lines[6].to_string()
    } else {
        format!("{}/.local/share", info.home)
    };
    let tail = lines[7..].join("\n");
    let parts: Vec<&str> = tail.split(PATH_MARK).collect();
    if parts.len() >= 3 {
        info.path = parts[parts.len() - 2].to_string();
    }
    let parts: Vec<&str> = rest.split(ENV_MARK).collect();
    if parts.len() >= 3 {
        if let Ok(raw) = STANDARD.decode(parts[parts.len() - 2].trim()) {
            info.env = login_env(&String::from_utf8_lossy(&raw));
        }
    }
    for kv in &info.env {
        if let Some(v) = kv.strip_prefix("PATH=") {
            if info.path.is_empty() {
                info.path = v.to_string();
            }
        }
    }
    Ok(info)
}

/// Go `parseStat`: GNU `stat -c '%F|%s|%Y'` or BSD `stat -f '%HT|%z|%m'`.
pub(crate) fn parse_stat(out: &str) -> HostResult<FileInfo> {
    let f: Vec<&str> = out.trim().split('|').collect();
    if f.len() != 3 {
        return Err(HostError::Other(format!("unexpected stat output {out:?}")));
    }
    let size: i64 = f[1].parse().unwrap_or(0);
    let sec: i64 = f[2].parse().unwrap_or(0);
    let mod_time = if sec >= 0 {
        UNIX_EPOCH + Duration::from_secs(sec as u64)
    } else {
        UNIX_EPOCH - Duration::from_secs(sec.unsigned_abs())
    };
    Ok(FileInfo {
        dir: f[0].to_lowercase().contains("directory"),
        size,
        mod_time,
    })
}

/// Go `realPathScript`: works where `realpath` has no `--`.
pub(crate) fn real_path_script(path: &str) -> String {
    let arg = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("./{path}")
    };
    let (q, a) = (quote(path), quote(&arg));
    format!("[ -e {q} ] || exit 44\nif [ -d {q} ]; then cd -P -- {q} && pwd -P; else realpath {a}; fi")
}

/// Go `host.ParseLoad`: the answer to the remote load script.
pub fn parse_load(out: &str) -> Load {
    let (first, rest) = out.split_once('\n').unwrap_or((out, ""));
    let cores: i32 = first.trim().parse().unwrap_or(0);
    let section = |name: &str, next: &str| -> String {
        let Some((_, after)) = rest.split_once(&format!("{name}\n")) else {
            return String::new();
        };
        if next.is_empty() {
            return after.to_string();
        }
        match after.split_once(&format!("{next}\n")) {
            Some((before, _)) => before.to_string(),
            None => after.to_string(),
        }
    };
    if rest.contains("__proc__\n") {
        return sysproc::parse_proc_load(
            cores,
            &section("__proc__", "__mem__"),
            &section("__mem__", ""),
        );
    }
    sysproc::parse_sysctl_load(
        cores,
        &section("__sysctl__", "__lvl__"),
        &section("__lvl__", "__pr__"),
        &section("__pr__", "__sw__"),
        &section("__sw__", ""),
    )
}

fn file_err(r: &CmdResult, path: &str) -> HostError {
    let msg = String::from_utf8_lossy(&r.err).trim().to_string();
    if msg.contains("No such file") || msg.contains("not found") || r.code == 44 {
        return HostError::NotExist(format!("open {path}: file does not exist"));
    }
    let msg = if msg.is_empty() {
        format!("exit status {}", r.code)
    } else {
        msg
    };
    HostError::Other(format!("open {path}: {msg}"))
}

pub(crate) fn octal(mode: u32) -> String {
    format!("{:o}", mode & 0o777)
}

/// Sleeps up to `d`, returning early when `done` closes or `retry` fires.
fn nap(d: Duration, retry: &Receiver<()>) {
    select! {
        recv(retry) -> _ => {},
        default(d) => {},
    }
}

impl SSH {
    /// Go `host.NewSSH`.
    pub fn new(name: &str, target: &str, opts: Vec<String>) -> Arc<SSH> {
        let (retry_tx, retry_rx) = bounded(1);
        Arc::new_cyclic(|me| SSH {
            name: name.to_string(),
            target: target.to_string(),
            opts,
            me: me.clone(),
            inner: Mutex::new(Inner {
                state: State::Unreachable,
                direct: direct_default(),
                ..Default::default()
            }),
            retry_tx,
            retry_rx,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    /// Go `SSH.Direct`.
    pub fn direct(&self) -> bool {
        self.inner.lock().direct
    }

    pub fn set_direct(&self, direct: bool) {
        self.inner.lock().direct = direct;
    }

    /// Go `SSH.Explain`: adds context (e.g. "the Codespace is stopped") to connection errors.
    pub fn set_explain(&self, f: impl Fn() -> String + Send + Sync + 'static) {
        self.inner.lock().explain = Some(Arc::new(f));
    }

    /// Go `SSH.SetWake`: a local shell command run before each connection attempt.
    pub fn set_wake(&self, w: &str) {
        self.inner.lock().wake = w.to_string();
    }

    pub fn wake(&self) -> String {
        self.inner.lock().wake.clone()
    }

    /// Go `SSH.Terminal`: a command line that opens an interactive session running `script`.
    pub fn terminal(&self, script: &str) -> String {
        let mut argv = vec!["ssh".to_string()];
        argv.extend(self.opts.iter().cloned());
        argv.push("-t".into());
        argv.push(self.target.clone());
        if !script.is_empty() {
            argv.push(remote_command(script));
        }
        line(&argv)
    }

    pub fn state(&self) -> State {
        self.inner.lock().state
    }

    pub fn last_error(&self) -> String {
        self.inner.lock().last_err.clone()
    }

    pub fn on_state(&self, f: impl Fn(State) + Send + Sync + 'static) {
        self.inner.lock().watchers.push(Arc::new(f));
    }

    fn set_state(&self, st: State, why: &str) {
        let (changed, ws) = {
            let mut g = self.inner.lock();
            let changed = g.state != st;
            g.state = st;
            if !why.is_empty() || st == State::Connected {
                g.last_err = why.to_string();
            }
            (changed, g.watchers.clone())
        };
        if changed {
            for f in ws {
                f(st);
            }
        }
    }

    fn ctl_path(&self) -> String {
        let mut g = self.inner.lock();
        if g.ctl_dir.is_empty() {
            g.ctl_dir = control_dir().unwrap_or_else(|e| {
                eprintln!("ssh control folder: {e}");
                std::env::temp_dir().to_string_lossy().into_owned()
            });
        }
        if g.ctl_tag.is_empty() {
            g.ctl_tag = format!("{}-{:08x}", std::process::id(), random_u32());
        }
        Path::new(&g.ctl_dir)
            .join(&g.ctl_tag)
            .to_string_lossy()
            .into_owned()
    }

    fn base_args(&self) -> Vec<String> {
        let mut a = self.mux_args();
        a.extend(["-o".into(), "ClearAllForwardings=yes".into()]);
        a
    }

    fn mux_args(&self) -> Vec<String> {
        let mut args = self.opts.clone();
        if !self.direct() {
            args.push("-o".into());
            args.push(format!("ControlPath={}", self.ctl_path()));
        }
        for a in [
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "ConnectTimeout=10",
        ] {
            args.push(a.into());
        }
        args
    }

    /// Go `SSH.Command`: the argv that runs `script` on the host through the shared connection.
    pub fn command(&self, script: &str) -> Vec<String> {
        let mut argv = vec!["ssh".to_string()];
        argv.extend(self.base_args());
        if !self.direct() {
            argv.extend(["-o".into(), "ControlMaster=no".into()]);
        }
        argv.extend([self.target.clone(), "--".into(), wrap(script)]);
        argv
    }

    /// Starts `script` on the host with its stdin/stdout as a byte stream, e.g. to dial a helper
    /// daemon (`exec helper connect dir`); Go's `startPipe(s.Command(...))`.
    pub fn dial_stdio(&self, script: &str) -> io::Result<Pipe> {
        start_pipe(&self.command(script))
    }

    /// Go `SSH.Begin`: keeps the host connected in the background.
    pub fn begin(&self) {
        {
            let mut g = self.inner.lock();
            if g.started {
                return;
            }
            g.started = true;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        thread::Builder::new()
            .name(format!("ssh-keep-{}", self.name))
            .spawn(move || me.keep())
            .expect("spawn ssh keeper");
    }

    /// Go `SSH.Reconnect`: wakes the keeper to try again now.
    pub fn reconnect(&self) {
        let _ = self.retry_tx.try_send(());
    }

    /// Go `SSH.Close`.
    pub fn close(&self) {
        let m = {
            let mut g = self.inner.lock();
            g.closed = true;
            g.master.as_ref().map(|m| m.reaper.clone())
        };
        if let Some(m) = m {
            m.end();
        }
        self.reconnect();
    }

    fn keep(&self) {
        let mut wait = Duration::from_secs(1);
        loop {
            let (closed, suspended) = {
                let g = self.inner.lock();
                (g.closed, g.suspended)
            };
            if closed {
                self.set_state(State::Unreachable, "disconnected");
                return;
            }
            if suspended {
                self.set_state(State::Unreachable, IDLE_REASON);
                let _ = self.retry_rx.recv();
                continue;
            }
            let ctx = Ctx::background().with_timeout(Duration::from_secs(60));
            match self.connect(&ctx) {
                Ok(()) => {
                    wait = Duration::from_secs(1);
                    let done = self.inner.lock().master.as_ref().map(|m| m.done.clone());
                    if let Some(done) = done {
                        let _ = done.recv();
                    }
                    {
                        let mut g = self.inner.lock();
                        g.master = None;
                        g.relays.clear();
                    }
                    self.set_state(State::Unreachable, "the connection dropped");
                }
                Err(e) => {
                    let mut why = e.to_string();
                    let explain = self.inner.lock().explain.clone();
                    if let Some(f) = explain {
                        let x = f();
                        if !x.is_empty() {
                            why = format!("{x}; {why}");
                        }
                    }
                    self.set_state(State::Unreachable, &why);
                    nap(wait, &self.retry_rx);
                    wait = (wait * 2).min(Duration::from_secs(60));
                }
            }
        }
    }

    /// Go `SSH.Connect`: starts the master, probes the host and writes its login environment.
    pub fn connect(&self, ctx: &Ctx) -> HostResult<()> {
        if self.inner.lock().master.is_some() {
            return Ok(());
        }
        self.set_state(State::Connecting, "");
        let wake = self.wake();
        if !wake.is_empty() {
            let r = exec(
                ctx,
                sysproc::shell_cmd(&wake),
                ExecOpts {
                    merge: true,
                    ..Default::default()
                },
            );
            let failure = match &r {
                Err(e) => Some((String::new(), e.to_string())),
                Ok(o) if !o.success() => Some((
                    String::from_utf8_lossy(&o.out).into_owned(),
                    match &o.status {
                        Ok(s) => sysproc::exit_text(s),
                        Err(e) => e.clone(),
                    },
                )),
                Ok(_) => None,
            };
            if let Some((out, err)) = failure {
                return Err(HostError::Other(format!(
                    "the wake command failed: {}",
                    first_line(&out, Some(&err))
                )));
            }
        }
        let direct = self.direct();
        if !direct {
            let _ = fs::remove_file(self.ctl_path());
        }
        let mut args = self.base_args();
        if direct {
            args.extend(["-N".into(), self.target.clone()]);
        } else {
            args.extend(
                [
                    "-N",
                    "-o",
                    "ControlMaster=yes",
                    "-o",
                    "ControlPersist=no",
                    &self.target,
                ]
                .map(String::from),
            );
        }
        let mut m = Command::new("ssh");
        m.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        sysproc::own_group(&mut m);
        let mut child = m.spawn().map_err(|e| spawn_err("ssh", e))?;
        let errb = Arc::new(Tail::new(4096));
        let err_thread = child.stderr.take().map(|mut r| {
            let errb = errb.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = r.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    errb.write(&buf[..n]);
                }
            })
        });
        let reaper = Reaper::new(child);
        let (done_tx, done) = bounded::<()>(0);
        {
            let exited = reaper.done();
            thread::spawn(move || {
                let _ = exited.recv();
                if let Some(t) = err_thread {
                    let _ = t.join();
                }
                drop(done_tx);
            });
        }
        if !direct {
            loop {
                let mut check = Command::new("ssh");
                let mut cargs = self.base_args();
                cargs.extend(["-O".into(), "check".into(), self.target.clone()]);
                check.args(cargs);
                if matches!(exec(ctx, check, ExecOpts::default()), Ok(o) if o.success()) {
                    break;
                }
                let until = Instant::now() + Duration::from_millis(150);
                loop {
                    if is_closed(&done) {
                        return Err(HostError::Other(ssh_failure(&errb.string())));
                    }
                    if ctx.err().is_some() {
                        reaper.end();
                        return Err(HostError::Other("ssh did not connect in time".into()));
                    }
                    let now = Instant::now();
                    if now >= until {
                        break;
                    }
                    select! {
                        recv(done) -> _ => {},
                        default((until - now).min(Duration::from_millis(20))) => {},
                    }
                }
            }
        }
        let closed = {
            let mut g = self.inner.lock();
            if !g.closed {
                g.master = Some(Master {
                    reaper: reaper.clone(),
                    done: done.clone(),
                });
                g.info = None;
            }
            g.closed
        };
        if closed {
            reaper.end();
            let _ = done.recv();
            return Err(HostError::Other("the host was closed".into()));
        }
        let probed = self.probe(ctx);
        if let Ok(info) = &probed {
            self.write_login_env(ctx, info);
        }
        if let Err(e) = probed {
            reaper.end();
            let _ = done.recv();
            self.inner.lock().master = None;
            if direct && !errb.is_empty() {
                return Err(HostError::Other(ssh_failure(&errb.string())));
            }
            return Err(e);
        }
        self.set_state(State::Connected, "");
        Ok(())
    }

    fn ready(&self) -> HostResult<()> {
        if self.inner.lock().master.is_none() {
            return Err(HostError::Offline);
        }
        Ok(())
    }

    fn probe(&self, ctx: &Ctx) -> HostResult<Info> {
        let out = self.raw_run(
            ctx,
            Cmd {
                timeout: Duration::from_secs(20),
                ..Default::default()
            },
            PROBE_SCRIPT,
        )?;
        if out.code != 0 {
            return Err(HostError::Other(format!(
                "could not read the host's details: {}",
                first_line(&String::from_utf8_lossy(&out.err), None)
            )));
        }
        let info = parse_probe(&String::from_utf8_lossy(&out.out))?;
        self.inner.lock().info = Some(info.clone());
        Ok(info)
    }

    /// Go `SSH.rawRun`: runs a shell script on the host.
    fn raw_run(&self, ctx: &Ctx, c: Cmd, script: &str) -> HostResult<CmdResult> {
        self.ready()?;
        let timeout = if c.timeout.is_zero() {
            Duration::from_secs(120)
        } else {
            c.timeout
        };
        let ctx = ctx.with_timeout(timeout);
        let argv = self.command(script);
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]);
        let o = exec(
            &ctx,
            cmd,
            ExecOpts {
                stdin: &c.stdin,
                max: cmd_max(c.max),
                cancel: CancelBy::Kill,
                ..Default::default()
            },
        )
        .map_err(|e| spawn_err("ssh", e))?;
        if o.success() {
            return Ok(CmdResult {
                out: o.out,
                err: o.err,
                code: 0,
                cut: o.cut,
            });
        }
        if ctx.err().is_some() {
            return Err(HostError::Other(format!(
                "the host did not answer in {}",
                go_duration(timeout)
            )));
        }
        if o.exited_nonzero() && o.code() == 255 {
            if self.ready().is_err() {
                return Err(HostError::Offline);
            }
            return Err(HostError::Other(ssh_failure(&String::from_utf8_lossy(
                &o.err,
            ))));
        }
        if o.exited_nonzero() {
            let code = o.code();
            return Ok(CmdResult {
                out: o.out,
                err: o.err,
                code,
                cut: o.cut,
            });
        }
        Err(HostError::Other(o.status.err().unwrap_or_default()))
    }

    fn path(&self) -> String {
        self.inner
            .lock()
            .info
            .as_ref()
            .map(|i| i.path.clone())
            .unwrap_or_default()
    }

    /// Go `SSH.Script`: runs a shell script with the login `PATH`.
    pub fn script(&self, ctx: &Ctx, script: &str, stdin: &[u8]) -> HostResult<CmdResult> {
        let p = self.path();
        let pre = if p.is_empty() {
            String::new()
        } else {
            format!("PATH={}; export PATH\n", quote(&p))
        };
        self.raw_run(
            ctx,
            Cmd {
                stdin: stdin.to_vec(),
                ..Default::default()
            },
            &format!("{pre}{script}"),
        )
    }

    fn simple(&self, ctx: &Ctx, path: &str, script: &str) -> HostResult<()> {
        let r = self.raw_run(ctx, Cmd::default(), script)?;
        if r.code != 0 {
            return Err(file_err(&r, path));
        }
        Ok(())
    }

    /// Go `SSH.Drop`: ends the shared connection (the keeper reconnects unless suspended).
    pub fn drop_connection(&self) {
        if self.direct() {
            let m = self.inner.lock().master.as_ref().map(|m| m.reaper.clone());
            if let Some(m) = m {
                m.kill();
            }
            return;
        }
        let mut args = self.mux_args();
        args.extend(["-O".into(), "exit".into(), self.target.clone()]);
        let _ = Command::new("ssh")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    /// Go `SSH.Suspend`: closes the connection while idle.
    pub fn suspend(&self) {
        self.inner.lock().suspended = true;
        self.set_state(State::Unreachable, IDLE_REASON);
        self.drop_connection();
        self.reconnect();
    }

    /// Go `SSH.Resume`.
    pub fn resume(&self) {
        self.inner.lock().suspended = false;
        self.reconnect();
    }

    pub fn suspended(&self) -> bool {
        self.inner.lock().suspended
    }

    fn write_login_env(&self, ctx: &Ctx, info: &Info) {
        let mut file = String::new();
        if !info.env.is_empty() && !info.data.is_empty() {
            let dir = format!("{}/switchboard", info.data);
            file = format!("{dir}/login.env");
            if self.mkdir_all(ctx, &dir, 0o700).is_err()
                || self
                    .write_file(ctx, &file, env_file(&info.env).as_bytes(), 0o600)
                    .is_err()
            {
                file.clear();
            }
        }
        self.inner.lock().env_file = file;
    }

    fn login_env_file(&self) -> String {
        self.inner.lock().env_file.clone()
    }
}

/// Go `host.EndOrphanMasters`: ends masters left behind by a Switchboard that is gone.
pub fn end_orphan_masters() {
    if cfg!(windows) {
        return;
    }
    let Ok(dir) = control_dir() else {
        return;
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some((owner, _)) = name.split_once('-') else {
            continue;
        };
        let Ok(pid) = owner.parse::<i32>() else {
            continue;
        };
        if pid == std::process::id() as i32 || sysproc::process_alive(pid) {
            continue;
        }
        let sock = Path::new(&dir).join(&name).to_string_lossy().into_owned();
        let ctx = Ctx::background().with_timeout(Duration::from_secs(10));
        let mut cmd = Command::new("ssh");
        cmd.args([
            "-o",
            &format!("ControlPath={sock}"),
            "-O",
            "exit",
            "orphan",
        ]);
        let _ = exec(&ctx, cmd, ExecOpts::default());
        let _ = fs::remove_file(&sock);
    }
}

// ---------------------------------------------------------------------------------------------
// Remote processes
// ---------------------------------------------------------------------------------------------

struct SshProc {
    reaper: Option<Arc<Reaper>>,
    stdin: Mutex<Option<ChildStdin>>,
    stderr: Tail,
    done: Receiver<()>,
    err: Mutex<Option<StoredErr>>,
    pid: AtomicI32,
    pid_set: Receiver<()>,
    pid_tx: Mutex<Option<Sender<()>>>,
    lost: AtomicBool,
    host: Weak<SSH>,
}

impl SshProc {
    fn new(reaper: Option<Arc<Reaper>>, stdin: Option<ChildStdin>, host: Weak<SSH>) -> (Self, Sender<()>) {
        let (done_tx, done) = bounded::<()>(0);
        let (pid_tx, pid_set) = closer();
        (
            SshProc {
                reaper,
                stdin: Mutex::new(stdin),
                stderr: Tail::new(4096),
                done,
                err: Mutex::new(None),
                pid: AtomicI32::new(0),
                pid_set,
                pid_tx,
                lost: AtomicBool::new(false),
                host,
            },
            done_tx,
        )
    }

    /// Go `sshProc.readStderr`: finds the remote pid among shell start-up noise.
    fn read_stderr<R: Read>(&self, r: R) {
        let mut found = false;
        read_lines(r, |l| {
            if !found {
                if let Some(rest) = l.strip_prefix(PID_MARK.as_bytes()) {
                    found = true;
                    let pid = String::from_utf8_lossy(rest).parse().unwrap_or(0);
                    self.pid.store(pid, Ordering::SeqCst);
                    self.pid_tx.lock().take();
                    return;
                }
            }
            let mut b = l.to_vec();
            b.push(b'\n');
            self.stderr.write(&b);
        });
        if !found {
            self.pid_tx.lock().take();
        }
    }
}

impl Proc for SshProc {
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
        redact(&self.stderr.string())
    }

    fn kill(&self) {
        let pid = self.pid();
        if pid > 0 {
            if let Some(h) = self.host.upgrade() {
                let ctx = Ctx::background().with_timeout(Duration::from_secs(15));
                let _ = h.raw_run(&ctx, Cmd::default(), &kill_tree_script(pid));
            }
        }
        if let Some(r) = &self.reaper {
            r.kill();
        }
    }

    fn pid(&self) -> i32 {
        match self.pid_set.recv_timeout(Duration::from_secs(5)) {
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => 0,
            _ => self.pid.load(Ordering::SeqCst),
        }
    }

    fn lost(&self) -> bool {
        let _ = self.done.recv();
        self.lost.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------------------------------
// Host
// ---------------------------------------------------------------------------------------------

impl Host for SSH {
    fn name(&self) -> &str {
        &self.name
    }

    fn is_local(&self) -> bool {
        false
    }

    fn state(&self) -> State {
        SSH::state(self)
    }

    fn info(&self, ctx: &Ctx) -> HostResult<Info> {
        if let Some(info) = self.inner.lock().info.clone() {
            return Ok(info);
        }
        self.ready()?;
        self.probe(ctx)
    }

    fn run(&self, ctx: &Ctx, c: Cmd) -> HostResult<CmdResult> {
        if c.argv.is_empty() {
            return Err(HostError::Other("empty command".into()));
        }
        let l = exec_line(
            &c.dir,
            &c.env,
            &self.path(),
            false,
            &c.argv,
            &self.login_env_file(),
        );
        self.raw_run(ctx, c, &l)
    }

    fn start(
        &self,
        sp: Spec,
        on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    ) -> HostResult<Arc<dyn Proc>> {
        self.ready()?;
        if sp.argv.is_empty() {
            return Err(HostError::Other("empty command".into()));
        }
        let script = format!(
            "printf '{PID_MARK}%s\\n' \"$$\" >&2\n{}",
            exec_line(
                &sp.dir,
                &sp.env,
                &self.path(),
                sp.low,
                &sp.argv,
                &self.login_env_file()
            )
        );
        let argv = self.command(&script);
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        sysproc::own_group(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| spawn_err("ssh", e))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let reaper = Reaper::new(child);
        let (p, done_tx) = SshProc::new(Some(reaper.clone()), stdin, self.me.clone());
        let p = Arc::new(p);
        let err_thread = {
            let p = p.clone();
            thread::spawn(move || {
                if let Some(r) = stderr {
                    p.read_stderr(r);
                } else {
                    p.pid_tx.lock().take();
                }
            })
        };
        let q = p.clone();
        thread::spawn(move || {
            if let Some(out) = stdout {
                read_lines(out, |l| on_line(l));
            }
            let _ = err_thread.join();
            let st = reaper.wait();
            let err = StoredErr::from_status(&st);
            let exit255 = err.as_ref().and_then(StoredErr::code) == Some(255);
            let suspended = err.is_some() && q.host.upgrade().is_some_and(|h| h.suspended());
            q.lost.store(exit255 || suspended, Ordering::SeqCst);
            *q.err.lock() = err;
            drop(done_tx);
        });
        Ok(p)
    }

    fn read_file(&self, ctx: &Ctx, path: &str, max: i64) -> HostResult<Vec<u8>> {
        let q = quote(path);
        let mut script = format!("[ -e {q} ] || exit 44\n");
        if max > 0 {
            script.push_str(&format!("head -c {max} -- {q}"));
        } else {
            script.push_str(&format!("cat -- {q}"));
        }
        let r = self.raw_run(
            ctx,
            Cmd {
                max: usize::MAX,
                timeout: Duration::from_secs(30 * 60),
                ..Default::default()
            },
            &script,
        )?;
        if r.code != 0 {
            return Err(file_err(&r, path));
        }
        Ok(r.out)
    }

    fn write_file(&self, ctx: &Ctx, path: &str, data: &[u8], mode: u32) -> HostResult<()> {
        let script = format!(
            "umask 077\nt=$(mktemp {}) || exit 1\ncat > \"$t\" && chmod {} \"$t\" && mv -f \"$t\" {} || {{ rm -f \"$t\"; exit 1; }}",
            quote(&format!("{path}.XXXXXXXX")),
            octal(mode),
            quote(path)
        );
        let r = self.raw_run(
            ctx,
            Cmd {
                stdin: data.to_vec(),
                ..Default::default()
            },
            &script,
        )?;
        if r.code != 0 {
            return Err(file_err(&r, path));
        }
        Ok(())
    }

    fn stat(&self, ctx: &Ctx, path: &str) -> HostResult<FileInfo> {
        let q = quote(path);
        let r = self.raw_run(
            ctx,
            Cmd::default(),
            &format!("[ -e {q} ] || exit 44\nstat -L -c '%F|%s|%Y' -- {q} 2>/dev/null || stat -L -f '%HT|%z|%m' -- {q}"),
        )?;
        if r.code != 0 {
            return Err(file_err(&r, path));
        }
        parse_stat(&String::from_utf8_lossy(&r.out))
    }

    fn remove(&self, ctx: &Ctx, path: &str) -> HostResult<()> {
        let q = quote(path);
        self.simple(
            ctx,
            path,
            &format!("[ -e {q} ] || [ -L {q} ] || exit 44\nrm -f -- {q}"),
        )
    }

    fn remove_all(&self, ctx: &Ctx, path: &str) -> HostResult<()> {
        self.simple(ctx, path, &format!("rm -rf -- {}", quote(path)))
    }

    fn mkdir_all(&self, ctx: &Ctx, path: &str, mode: u32) -> HostResult<()> {
        self.simple(
            ctx,
            path,
            &format!("mkdir -p -m {} -- {}", octal(mode), quote(path)),
        )
    }

    fn real_path(&self, ctx: &Ctx, path: &str) -> HostResult<String> {
        let r = self.raw_run(ctx, Cmd::default(), &real_path_script(path))?;
        if r.code != 0 {
            return Err(file_err(&r, path));
        }
        Ok(String::from_utf8_lossy(&r.out).trim().to_string())
    }

    fn copy_file(&self, ctx: &Ctx, src: &str, dst: &str) -> HostResult<()> {
        self.simple(
            ctx,
            src,
            &format!(
                "[ -e {s} ] || exit 44\n(umask 077; cp -p -- {s} {d})",
                s = quote(src),
                d = quote(dst)
            ),
        )
    }

    fn temp_file(&self, ctx: &Ctx, prefix: &str) -> HostResult<String> {
        let r = self.raw_run(
            ctx,
            Cmd::default(),
            &format!(
                "umask 077; mktemp \"${{TMPDIR:-/tmp}}/{}XXXXXXXX\"",
                prefix.replace('\'', "")
            ),
        )?;
        if r.code != 0 {
            return Err(HostError::Other(
                String::from_utf8_lossy(&r.err).trim().to_string(),
            ));
        }
        Ok(String::from_utf8_lossy(&r.out).trim().to_string())
    }

    fn read_at(&self, ctx: &Ctx, path: &str, off: i64, n: usize) -> HostResult<Vec<u8>> {
        let q = quote(path);
        let r = self.raw_run(
            ctx,
            Cmd {
                max: usize::MAX,
                timeout: Duration::from_secs(10 * 60),
                ..Default::default()
            },
            &format!(
                "[ -e {q} ] || exit 44\ntail -c +{} -- {q} | head -c {n}",
                off + 1
            ),
        )?;
        if r.code != 0 {
            return Err(file_err(&r, path));
        }
        Ok(r.out)
    }

    fn append(&self, ctx: &Ctx, path: &str, data: &[u8]) -> HostResult<()> {
        let r = self.raw_run(
            ctx,
            Cmd {
                stdin: data.to_vec(),
                timeout: Duration::from_secs(10 * 60),
                ..Default::default()
            },
            &format!("umask 077\ncat >> {}", quote(path)),
        )?;
        if r.code != 0 {
            return Err(file_err(&r, path));
        }
        Ok(())
    }

    fn load(&self, ctx: &Ctx) -> HostResult<Load> {
        let r = self.raw_run(
            ctx,
            Cmd {
                timeout: Duration::from_secs(20),
                ..Default::default()
            },
            LOAD_SCRIPT,
        )?;
        Ok(parse_load(&String::from_utf8_lossy(&r.out)))
    }

    fn usage(&self, ctx: &Ctx, pids: &[i32]) -> HostResult<HashMap<i32, Usage>> {
        let r = self.raw_run(
            ctx,
            Cmd {
                timeout: Duration::from_secs(20),
                ..Default::default()
            },
            "ps -A -o pid=,ppid=,%cpu=,rss=,comm=",
        )?;
        let procs = sysproc::parse_procs(&String::from_utf8_lossy(&r.out));
        Ok(pids
            .iter()
            .map(|&pid| (pid, sysproc::tree_usage(&procs, pid)))
            .collect())
    }

    fn relay(&self, ctx: &Ctx, port: u16) -> HostResult<u16> {
        self.ready()?;
        if self.direct() {
            return Err(HostError::Other(
                "plain ssh without connection sharing cannot forward the tool server; use the helper"
                    .into(),
            ));
        }
        if let Some(&p) = self.inner.lock().relays.get(&port) {
            return Ok(p);
        }
        let spec = format!("127.0.0.1:0:127.0.0.1:{port}");
        let mut args = self.mux_args();
        args.extend([
            "-O".into(),
            "forward".into(),
            "-R".into(),
            spec,
            self.target.clone(),
        ]);
        let mut cmd = Command::new("ssh");
        cmd.args(args);
        let o = exec(ctx, cmd, ExecOpts::default());
        let o = match o {
            Ok(o) if o.success() => o,
            Ok(o) => {
                let err = match &o.status {
                    Ok(s) => sysproc::exit_text(s),
                    Err(e) => e.clone(),
                };
                return Err(HostError::Other(format!(
                    "the host refused a forwarded port: {}",
                    first_line(&String::from_utf8_lossy(&o.err), Some(&err))
                )));
            }
            Err(e) => {
                return Err(HostError::Other(format!(
                    "the host refused a forwarded port: {}",
                    spawn_err("ssh", e)
                )))
            }
        };
        let text = String::from_utf8_lossy(&o.out).trim().to_string();
        let p = match text.parse::<i64>() {
            Ok(p) if p > 0 && p <= u16::MAX as i64 => p as u16,
            _ => {
                return Err(HostError::Other(format!(
                    "ssh did not report the forwarded port: {text:?}"
                )))
            }
        };
        self.inner.lock().relays.insert(port, p);
        Ok(p)
    }

    fn as_watcher(&self) -> Option<&dyn Watcher> {
        Some(self)
    }

    fn as_closer(&self) -> Option<&dyn Closer> {
        Some(self)
    }

    fn last_error(&self) -> String {
        SSH::last_error(self)
    }

    fn reconnect(&self) {
        SSH::reconnect(self)
    }

    fn tune_ssh(&self, _idle: Duration, wake: Option<String>) {
        if let Some(w) = wake {
            self.set_wake(&w);
        }
    }

    fn terminal(&self, script: &str) -> Option<String> {
        Some(SSH::terminal(self, script))
    }

    fn suspend(&self) {
        SSH::suspend(self);
    }

    fn resume(&self) {
        SSH::resume(self);
    }

    fn suspended(&self) -> bool {
        SSH::suspended(self)
    }
}

impl Watcher for SSH {
    fn on_state(&self, f: Box<dyn Fn(State) + Send + Sync>) {
        self.inner.lock().watchers.push(Arc::from(f));
    }
}

impl Closer for SSH {
    fn close(&self) {
        SSH::close(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;
    use crate::types::output;
    use std::net::TcpListener;

    // ---- tests that run everywhere -------------------------------------------------------

    // ssh_test.go: TestProbeReadsTheLoginPathPastBannerNoise
    #[test]
    fn probe_reads_the_login_path_past_banner_noise() {
        let out = format!("Welcome!\n{INFO_MARK}\nLinux\naarch64\n/home/u\n/tmp/\n8\n/bin/bash\n\nmotd {PATH_MARK}/usr/bin:/home/u/.local/bin{PATH_MARK}\n");
        let info = parse_probe(&out).unwrap();
        assert!(info.env.is_empty(), "an environment from nowhere: {:?}", info.env);
        assert_eq!(info.os, "linux");
        assert_eq!(info.arch, "arm64");
        assert_eq!(info.home, "/home/u");
        assert_eq!(info.temp, "/tmp");
        assert_eq!(info.data, "/home/u/.local/share");
        assert_eq!(info.cores, 8);
        assert_eq!(info.shell, "/bin/bash");
        assert_eq!(info.path, "/usr/bin:/home/u/.local/bin");
    }

    // ssh_test.go: TestProbeReadsTheLoginEnvironment
    #[test]
    fn probe_reads_the_login_environment() {
        let env = "HOME=/home/u\nANTHROPIC_API_KEY=k1\nMULTI=a\nb\nPWD=/x\nSHLVL=2\nSSH_CONNECTION=1 2 3 4\n_=/usr/bin/env\n";
        let out = format!(
            "{INFO_MARK}\nLinux\nx86_64\n/home/u\n/tmp\n4\n/bin/bash\n\n{PATH_MARK}/usr/bin{PATH_MARK}\n{ENV_MARK}{}{ENV_MARK}\n",
            STANDARD.encode(env)
        );
        let info = parse_probe(&out).unwrap();
        assert_eq!(
            info.env,
            vec!["HOME=/home/u", "ANTHROPIC_API_KEY=k1", "MULTI=a\nb"]
        );
        assert_eq!(info.arch, "amd64");
    }

    // ssh_test.go: TestProbeTakesTheLoginPathFromTheLoginEnvironment
    #[test]
    fn probe_takes_the_login_path_from_the_login_environment() {
        let env = "PATH=/usr/bin:/home/u/.local/bin\nHOME=/home/u\n";
        let out = format!(
            "{INFO_MARK}\nLinux\nx86_64\n/home/u\n/tmp\n4\n/bin/bash\n\n{ENV_MARK}{}{ENV_MARK}\n",
            STANDARD.encode(env)
        );
        assert_eq!(
            parse_probe(&out).unwrap().path,
            "/usr/bin:/home/u/.local/bin"
        );
    }

    #[test]
    fn probe_rejects_missing_or_short_answers() {
        assert!(parse_probe("nothing").is_err());
        assert!(parse_probe(&format!("{INFO_MARK}\nLinux\n")).is_err());
        let mac = format!("{INFO_MARK}\nDarwin\narm64\n/Users/u\n/tmp\n0\n/bin/zsh\n/x\n");
        let info = parse_probe(&mac).unwrap();
        assert_eq!(info.data, "/Users/u/Library/Application Support");
        assert_eq!(info.cores, 1);
    }

    // ssh_test.go: TestStatParsesGnuAndBsdOutput
    #[test]
    fn stat_parses_gnu_and_bsd_output() {
        for out in ["directory|4096|1700000000\n", "Directory|64|1700000000\n"] {
            let fi = parse_stat(out).unwrap();
            assert!(fi.dir, "{out:?}");
            assert_eq!(
                fi.mod_time,
                UNIX_EPOCH + Duration::from_secs(1_700_000_000)
            );
        }
        let fi = parse_stat("regular file|12|1700000000").unwrap();
        assert!(!fi.dir);
        assert_eq!(fi.size, 12);
        assert!(parse_stat("a|b").is_err());
    }

    // ssh_test.go: TestLoadParsesLinuxAndMacOutput
    #[test]
    fn load_parses_linux_and_mac_output() {
        let l = parse_load("4\n__proc__\n1.50 1.00 0.50 1/100 1\n__mem__\nMemTotal: 1000 kB\nMemAvailable: 250 kB\nSwapTotal: 0 kB\n");
        assert_eq!((l.cores, l.load1, l.mem_free), (4, 1.5, 25));
        let m = parse_load("8\n__sysctl__\n{ 2.00 1.00 1.00 }\n__lvl__\n40\n__pr__\n1\n__sw__\ntotal = 1024.00M  used = 10.00M  free = 1014.00M\n");
        assert_eq!((m.cores, m.load1, m.mem_free, m.pressure), (8, 2.0, 40, 1));
        assert_eq!(m.swap, "10.00M");
    }

    // quote_test.go: TestRealPathWorksWhereRealpathTakesNoDoubleDash
    #[test]
    fn real_path_works_where_realpath_takes_no_double_dash() {
        let bin = tempfile::tempdir().unwrap();
        let fake = "#!/bin/sh\nfor a; do [ \"$a\" = -- ] && { echo \"--: No such file or directory\" >&2; exit 1; }; done\nexec /bin/realpath \"$@\" 2>/dev/null || exec /usr/bin/realpath \"$@\"\n";
        let p = bin.path().join("realpath");
        fs::write(&p, fake).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f.txt");
        fs::write(&file, "").unwrap();
        let out = Command::new("sh")
            .arg("-c")
            .arg(real_path_script(&file.to_string_lossy()))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.path().display()))
            .output()
            .unwrap();
        let want = fs::canonicalize(&file).unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            want.to_string_lossy()
        );
    }

    // quote_test.go: TestAWakeScriptRunsInThisMachinesShell
    #[test]
    fn a_wake_script_runs_in_this_machines_shell() {
        let out = sysproc::shell_cmd("echo wake").output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "wake");
    }

    // ssh_test.go: TestThePidIsFoundAfterWarningsFromShellStartup
    #[test]
    fn the_pid_is_found_after_warnings_from_shell_startup() {
        let (p, _done) = SshProc::new(None, None, Weak::new());
        p.read_stderr(io::Cursor::new(format!(
            "zshenv: no such file\n{PID_MARK}4242\nreal error\n"
        )));
        assert!(is_closed(&p.pid_set));
        assert_eq!(p.pid.load(Ordering::SeqCst), 4242);
        let got = p.stderr.string();
        assert!(
            !got.contains(PID_MARK) && got.contains("zshenv") && got.contains("real error"),
            "stderr {got:?}"
        );
    }

    // ssh_test.go: TestACommandForTheUserToTypeWorksUnderAnyLoginShell
    #[test]
    fn a_command_for_the_user_to_type_works_under_any_login_shell() {
        let script = format!(
            "cd /tmp && test -n \"${{SHELL:-sh}}\" && K={} printenv K",
            quote("/tmp/my dir")
        );
        for sh in ["sh", "bash", "zsh", "csh", "tcsh", "fish"] {
            let Ok(out) = Command::new(sh)
                .arg("-c")
                .arg(remote_command(&script))
                .output()
            else {
                continue;
            };
            assert!(out.status.success(), "{sh}: {out:?}");
            assert_eq!(String::from_utf8_lossy(&out.stdout), "/tmp/my dir\n", "{sh}");
        }
        assert_eq!(remote_command("ls -la /tmp"), "ls -la /tmp");
    }

    #[test]
    fn the_probe_script_runs_here_and_parses() {
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(PROBE_SCRIPT)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let info = parse_probe(&String::from_utf8_lossy(&out.stdout)).unwrap();
        assert!(!info.home.is_empty());
        assert!(info.cores >= 1);
        assert!(!info.path.is_empty(), "no login PATH from {out:?}");
        assert!(["darwin", "linux"].contains(&info.os.as_str()));
    }

    #[test]
    fn the_load_and_kill_scripts_run_here() {
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(LOAD_SCRIPT)
            .output()
            .unwrap();
        assert!(parse_load(&String::from_utf8_lossy(&out.stdout)).cores >= 1);

        let mut child = Command::new("/bin/sh")
            .args(["-c", "sleep 60 & sleep 61"])
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(200));
        let st = Command::new("/bin/sh")
            .arg("-c")
            .arg(kill_tree_script(child.id() as i32))
            .status()
            .unwrap();
        assert!(st.success());
        assert!(!child.wait().unwrap().success());
    }

    #[test]
    fn commands_and_terminals_are_built_like_go() {
        let s = SSH::new("box", "me@box", vec!["-p".into(), "2222".into()]);
        s.set_direct(true);
        let argv = s.command("echo hi");
        assert_eq!(argv[0], "ssh");
        assert_eq!(&argv[1..3], &["-p", "2222"]);
        assert!(!argv.iter().any(|a| a.starts_with("ControlPath=")));
        assert!(argv.contains(&"ClearAllForwardings=yes".to_string()));
        assert_eq!(argv[argv.len() - 2], "--");
        assert_eq!(argv[argv.len() - 3], "me@box");
        assert_eq!(argv[argv.len() - 1], wrap("echo hi"));
        s.set_direct(false);
        let argv = s.command("echo hi");
        assert!(argv.iter().any(|a| a.starts_with("ControlPath=")));
        assert!(argv.contains(&"ControlMaster=no".to_string()));
        assert_eq!(s.terminal(""), "ssh -p 2222 -t me@box");
        assert_eq!(
            s.terminal("echo $HOME"),
            "ssh -p 2222 -t me@box 'sh -c '\\''echo $HOME'\\'''"
        );
        assert_eq!(s.state(), State::Unreachable);
        assert!(s.run(&Ctx::background(), Cmd { argv: vec!["true".into()], ..Default::default() })
            .unwrap_err()
            .is_offline());
        assert!(s.relay(&Ctx::background(), 1).unwrap_err().is_offline());
        assert!(control_dir().is_ok());
    }

    #[test]
    fn failures_read_plainly() {
        assert_eq!(
            ssh_failure("Host key verification failed.\n"),
            "the host key is not known. Connect once in a terminal with ssh to accept it"
        );
        assert_eq!(
            ssh_failure("x\nssh: Could not resolve hostname nope\n"),
            "the host name does not resolve"
        );
        assert_eq!(ssh_failure("a\nlast words sk-ant-abc\n"), "last words [hidden]");
        assert_eq!(ssh_failure(""), "ssh could not connect");
        assert_eq!(first_line("\n a \nb", None), "a ");
        assert_eq!(first_line("\n a\nb", None), "a");
        assert_eq!(first_line("", Some("boom")), "boom");
    }

    #[test]
    fn a_failing_connection_reports_why_and_backs_off() {
        let s = SSH::new("nowhere", "nobody@host.invalid", vec![]);
        s.set_wake("exit 3");
        s.set_explain(|| "the Codespace is stopped".into());
        let (tx, rx) = bounded(8);
        s.on_state(move |st| {
            let _ = tx.send(st);
        });
        s.begin();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !s.last_error().contains("wake command failed") {
            assert!(Instant::now() < deadline, "no failure: {}", s.last_error());
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            s.last_error(),
            "the Codespace is stopped; the wake command failed: exit status 3"
        );
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), State::Connecting);
        s.close();
        let deadline = Instant::now() + Duration::from_secs(10);
        while s.last_error() != "disconnected" {
            assert!(Instant::now() < deadline, "not closed: {}", s.last_error());
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_suspended_host_waits_for_a_resume() {
        let s = SSH::new("idle", "nobody@host.invalid", vec![]);
        s.set_direct(true);
        s.suspend();
        assert!(s.suspended());
        assert_eq!(s.last_error(), IDLE_REASON);
        s.resume();
        assert!(!s.suspended());
        s.close();
    }

    // ---- tests against a real host (SWITCHBOARD_TEST_SSH="[opts...] target") --------------

    fn test_spec() -> Option<(String, Vec<String>)> {
        let spec = std::env::var("SWITCHBOARD_TEST_SSH").unwrap_or_default();
        if spec.is_empty() {
            eprintln!("SWITCHBOARD_TEST_SSH is not set");
            return None;
        }
        let mut f: Vec<String> = spec.split_whitespace().map(String::from).collect();
        let target = f.pop()?;
        Some((target, f))
    }

    struct Closing(Arc<SSH>);
    impl Drop for Closing {
        fn drop(&mut self) {
            self.0.close();
        }
    }
    impl std::ops::Deref for Closing {
        type Target = Arc<SSH>;
        fn deref(&self) -> &Arc<SSH> {
            &self.0
        }
    }

    fn test_ssh_with(direct: bool) -> Option<Closing> {
        let (target, opts) = test_spec()?;
        let s = SSH::new("test", &target, opts);
        s.set_direct(direct);
        let ctx = Ctx::background().with_timeout(Duration::from_secs(30));
        s.connect(&ctx).expect("connect");
        Some(Closing(s))
    }

    fn test_ssh() -> Option<Closing> {
        test_ssh_with(direct_default())
    }

    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn ssh_host_runs_commands_and_files() {
        let Some(s) = test_ssh() else { return };
        let ctx = Ctx::background();
        let info = s.info(&ctx).unwrap();
        assert!(!info.home.is_empty() && !info.path.is_empty(), "{info:?}");
        let r = s
            .run(
                &ctx,
                Cmd {
                    argv: argv(&["sh", "-c", r#"printf '%s|%s' "$1" "$FOO"; cat; exit 3"#, "x", "it's -n"]),
                    env: vec!["FOO=a b".into()],
                    stdin: b"in".to_vec(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!((r.code, String::from_utf8_lossy(&r.out).as_ref()), (3, "it's -n|a bin"));
        let tmp = s.temp_file(&ctx, "sbtest-").unwrap();
        s.write_file(&ctx, &tmp, b"hello\x00world", 0o600).unwrap();
        assert_eq!(s.read_file(&ctx, &tmp, 5).unwrap(), b"hello");
        let fi = s.stat(&ctx, &tmp).unwrap();
        assert_eq!((fi.size, fi.dir), (11, false));
        assert!(s
            .read_file(&ctx, &format!("{tmp}-missing"), 0)
            .unwrap_err()
            .is_not_exist());
        s.copy_file(&ctx, &tmp, &format!("{tmp}-copy")).unwrap();
        let fc = s.stat(&ctx, &format!("{tmp}-copy")).unwrap();
        assert_eq!(fc.mod_time, fi.mod_time, "copy lost its time");
        let l = s.load(&ctx).unwrap();
        assert!(l.cores >= 1, "{l:?}");
        let _ = s.remove(&ctx, &format!("{tmp}-copy"));
        let _ = s.remove(&ctx, &tmp);
    }

    #[test]
    fn ssh_process_streams_lines_and_ends_on_close() {
        let Some(s) = test_ssh() else { return };
        let got = Arc::new(Mutex::new(Vec::<String>::new()));
        let g = got.clone();
        let p = s
            .start(
                Spec {
                    argv: argv(&["sh", "-c", r#"while read l; do echo "got $l"; done; echo bye"#]),
                    low: true,
                    ..Default::default()
                },
                Box::new(move |b| g.lock().push(String::from_utf8_lossy(b).into())),
            )
            .unwrap();
        assert!(p.pid() > 0, "no remote pid");
        let u = s.usage(&Ctx::background(), &[p.pid()]).unwrap();
        assert!(u[&p.pid()].rss != 0, "usage {u:?}");
        p.write(b"one\n").unwrap();
        p.close_input().unwrap();
        select! {
            recv(p.done()) -> _ => {},
            default(Duration::from_secs(10)) => panic!("process did not end"),
        }
        assert_eq!(got.lock().join(","), "got one,bye");
        assert!(!p.lost());
    }

    #[test]
    fn ssh_kill_ends_detached_children() {
        let Some(s) = test_ssh() else { return };
        let p = s
            .start(
                Spec {
                    argv: argv(&["sh", "-c", "sleep 777 & cat"]),
                    ..Default::default()
                },
                Box::new(|_| {}),
            )
            .unwrap();
        thread::sleep(Duration::from_millis(300));
        p.kill();
        let _ = p.done().recv();
        let r = s
            .run(
                &Ctx::background(),
                Cmd {
                    argv: argv(&["sh", "-c", "ps -A -o args= | grep -c '^sleep 777$' || true"]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&r.out).trim(), "0", "child survived");
    }

    #[test]
    fn ssh_relay_reaches_this_mac() {
        let Some(s) = test_ssh() else { return };
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = ln.local_addr().unwrap().port();
        thread::spawn(move || {
            for mut c in ln.incoming().flatten() {
                let mut buf = [0u8; 1024];
                let n = c.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = format!("mac:{path}");
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let rp = s.relay(&Ctx::background(), port).unwrap();
        let r = s
            .run(
                &Ctx::background(),
                Cmd {
                    argv: argv(&["curl", "-s", &format!("http://127.0.0.1:{rp}/secret")]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&r.out), "mac:/secret");
    }

    #[test]
    fn an_ssh_host_without_connection_sharing_runs_and_notices_a_drop() {
        let Some(s) = test_ssh_with(true) else { return };
        let r = s
            .run(
                &Ctx::background(),
                Cmd {
                    argv: argv(&["sh", "-c", "echo direct"]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(r.out, b"direct\n");
        assert!(s.relay(&Ctx::background(), 1).is_err());
        let (tx, rx) = bounded(4);
        s.on_state(move |st| {
            let _ = tx.send(st);
        });
        s.begin();
        s.drop_connection();
        let st = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the drop went unnoticed");
        assert_ne!(st, State::Connected);
    }

    #[test]
    fn a_whole_file_read_over_ssh_is_not_cut_short() {
        let Some(s) = test_ssh() else { return };
        let ctx = Ctx::background();
        let tmp = s.temp_file(&ctx, "sbbig-").unwrap();
        output(
            &ctx,
            &**s,
            Cmd {
                argv: argv(&["sh", "-c", r#"head -c 73400320 /dev/zero > "$1""#, "sh", &tmp]),
                ..Default::default()
            },
        )
        .unwrap();
        let b = s.read_file(&ctx, &tmp, 0).unwrap();
        let _ = s.remove(&ctx, &tmp);
        assert_eq!(b.len(), 73400320);
    }

    #[test]
    fn a_process_ended_by_an_idle_close_is_lost() {
        if test_spec().is_none() {
            return;
        }
        let mut pids = Vec::new();
        for i in 0..5 {
            let s = test_ssh().unwrap();
            s.begin();
            while s.state() != State::Connected {
                thread::sleep(Duration::from_millis(10));
            }
            let p = s
                .start(
                    Spec {
                        argv: argv(&["sh", "-c", "trap 'exit 3' HUP TERM; while :; do sleep 0.05; done"]),
                        ..Default::default()
                    },
                    Box::new(|_| {}),
                )
                .unwrap();
            thread::sleep(Duration::from_millis(300));
            pids.push(p.pid().to_string());
            s.suspend();
            select! {
                recv(p.done()) -> _ => {},
                default(Duration::from_secs(30)) => panic!("the process outlived the idle close"),
            }
            assert!(p.lost(), "try {i}: not lost after an idle close: {:?}", p.err());
        }
        let s = test_ssh().unwrap();
        let mut a = argv(&["kill", "-KILL"]);
        a.extend(pids);
        let _ = output(&Ctx::background(), &**s, Cmd { argv: a, ..Default::default() });
    }

    #[test]
    fn a_host_reconnects_after_its_master_was_killed_hard() {
        let Some(s) = test_ssh() else { return };
        s.begin();
        let wait_for = |st: State| {
            let deadline = Instant::now() + Duration::from_secs(45);
            while s.state() != st {
                assert!(Instant::now() < deadline, "state {}, want {st} ({})", s.state(), s.last_error());
                thread::sleep(Duration::from_millis(50));
            }
        };
        wait_for(State::Connected);
        let m = s.inner.lock().master.as_ref().map(|m| m.reaper.clone()).unwrap();
        m.kill();
        let deadline = Instant::now() + Duration::from_secs(10);
        while s.state() == State::Connected && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        wait_for(State::Connected);
        output(&Ctx::background(), &**s, Cmd { argv: argv(&["true"]), ..Default::default() })
            .expect("after a reconnect");
    }

    #[test]
    fn a_master_left_by_a_switchboard_that_is_gone_is_ended() {
        let Some((target, opts)) = test_spec() else { return };
        let s = SSH::new("orphan", &target, opts.clone());
        s.inner.lock().ctl_tag = "999999-orphan".into();
        let ctx = Ctx::background().with_timeout(Duration::from_secs(30));
        s.connect(&ctx).unwrap();
        let done = s.inner.lock().master.as_ref().unwrap().done.clone();
        let mine = Closing(SSH::new("mine", &target, opts));
        mine.connect(&ctx).unwrap();
        end_orphan_masters();
        select! {
            recv(done) -> _ => {},
            default(Duration::from_secs(10)) => { s.close(); panic!("the orphaned master still runs") },
        }
        output(&ctx, &**mine, Cmd { argv: argv(&["true"]), ..Default::default() })
            .expect("this Switchboard's own master was ended");
    }

    #[test]
    fn a_close_while_connecting_leaves_no_connection_running() {
        if test_spec().is_none() {
            return;
        }
        for direct in [false, true] {
            let (target, opts) = test_spec().unwrap();
            let s = SSH::new("test", &target, opts);
            s.set_direct(direct);
            let dir = tempfile::tempdir().unwrap();
            let gate = dir.path().join("gate");
            s.set_wake(&format!("touch {}; sleep 1", quote(&gate.to_string_lossy())));
            s.begin();
            while !gate.exists() {
                thread::sleep(Duration::from_millis(10));
            }
            s.close();
            thread::sleep(Duration::from_secs(3));
            let m = s.inner.lock().master.as_ref().map(|m| m.reaper.clone());
            if let Some(m) = m {
                if !m.exited() {
                    m.end();
                    panic!("direct {direct}: a connection made during Close is still running");
                }
            }
        }
    }

    #[test]
    fn local_is_usable_through_output() {
        let out = output(
            &Ctx::background(),
            &Local::new(),
            Cmd {
                argv: argv(&["echo", "ok"]),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(out, b"ok\n");
    }
}
