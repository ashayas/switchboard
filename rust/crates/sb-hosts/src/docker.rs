//! Docker container and dev container transport (port of `host/docker.go`).
//!
//! A [`Docker`] host reaches a running container via `docker exec` (optionally with a Docker
//! `--context` and `-u <user>`), and when `folder` is set it brings up a dev container via
//! `devcontainer up --workspace-folder <folder>` on start and whenever the user asks via
//! [`Docker::bring_up`].
//!
//! Like Go's `Docker` embedding `Offline`, only the container lifecycle and bootstrap methods
//! (`info`, `run`, `mkdir_all`, `write_file`, `stat`, plus `command`, `terminal`, `detached`,
//! `dial_stdio`) are implemented directly; streaming processes, remaining file operations, load,
//! usage and port relay return [`HostError::Offline`] until wrapped by `sb-hostd`.

use std::collections::HashMap;
use std::io;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{bounded, select, Receiver, Sender};
use parking_lot::Mutex;
use serde::Deserialize;

use crate::local::{
    cmd_max, exec, go_duration, is_closed, spawn_err, start_pipe, CancelBy, ExecOpts, Pipe,
};
use crate::quote::{exec_line, line, quote};
use crate::ssh::{first_line, octal, parse_probe, parse_stat, PROBE_SCRIPT};
use crate::sysproc;
use crate::types::{
    Closer, Cmd, CmdResult, Ctx, FileInfo, Host, HostError, HostResult, Info, Load, Proc, Spec,
    State, Usage, Watcher,
};

/// Default interval between container liveness checks (Go `host.DockerCheckEvery = 15 * time.Second`).
pub const DEFAULT_DOCKER_CHECK_EVERY: Duration = Duration::from_secs(15);

static DOCKER_CHECK_EVERY_NS: AtomicU64 = AtomicU64::new(15_000_000_000);

/// Go `host.DockerCheckEvery`: interval between liveness checks for new [`Docker`] hosts.
pub fn docker_check_every() -> Duration {
    Duration::from_nanos(DOCKER_CHECK_EVERY_NS.load(Ordering::SeqCst))
}

/// Sets Go `host.DockerCheckEvery` for [`Docker`] hosts created afterwards.
pub fn set_docker_check_every(d: Duration) {
    let ns = u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
    DOCKER_CHECK_EVERY_NS.store(ns, Ordering::SeqCst);
}

type StateFn = Arc<dyn Fn(State) + Send + Sync>;

struct Inner {
    container: String,
    user: String,
    state: State,
    last_err: String,
    info: Option<Info>,
    workspace: String,
    watchers: Vec<StateFn>,
    stop_tx: Option<Sender<()>>,
    started: bool,
    bring_up: bool,
}

/// Go `host.Docker`: a Docker container or dev container reached through `docker exec`.
pub struct Docker {
    name: String,
    context: String,
    folder: String,
    me: Weak<Docker>,
    inner: Mutex<Inner>,
    stop_rx: Receiver<()>,
    retry_tx: Sender<()>,
    retry_rx: Receiver<()>,
    every: Duration,
}

#[derive(Debug, Default, Deserialize)]
struct DevcontainerUp {
    #[serde(default)]
    outcome: String,
    #[serde(rename = "containerId", default)]
    container: String,
    #[serde(rename = "remoteUser", default)]
    user: String,
    #[serde(rename = "remoteWorkspaceFolder", default)]
    workspace: String,
    #[serde(default)]
    message: String,
}

impl Docker {
    /// Go `host.NewDocker`.
    pub fn new(
        name: &str,
        context: &str,
        container: &str,
        user: &str,
        folder: &str,
    ) -> Arc<Docker> {
        let (stop_tx, stop_rx) = bounded::<()>(0);
        let (retry_tx, retry_rx) = bounded::<()>(1);
        let every = docker_check_every();
        Arc::new_cyclic(|me| Docker {
            name: name.to_string(),
            context: context.to_string(),
            folder: folder.to_string(),
            me: me.clone(),
            inner: Mutex::new(Inner {
                container: container.to_string(),
                user: user.to_string(),
                state: State::Unreachable,
                last_err: String::new(),
                info: None,
                workspace: String::new(),
                watchers: Vec::new(),
                stop_tx: Some(stop_tx),
                started: false,
                bring_up: true,
            }),
            stop_rx,
            retry_tx,
            retry_rx,
            every,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn context(&self) -> &str {
        &self.context
    }

    pub fn folder(&self) -> &str {
        &self.folder
    }

    pub fn container(&self) -> String {
        self.inner.lock().container.clone()
    }

    pub fn user(&self) -> String {
        self.inner.lock().user.clone()
    }

    pub fn state(&self) -> State {
        self.inner.lock().state
    }

    pub fn last_error(&self) -> String {
        self.inner.lock().last_err.clone()
    }

    /// Go `Docker.Workspace`: the `remoteWorkspaceFolder` reported by `devcontainer up`.
    pub fn workspace(&self) -> String {
        self.inner.lock().workspace.clone()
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
            if st != State::Connected {
                g.info = None;
            }
            (changed, g.watchers.clone())
        };
        if changed {
            for f in ws {
                f(st);
            }
        }
    }

    fn docker_args(&self, args: &[String]) -> Vec<String> {
        let mut out = vec!["docker".to_string()];
        if !self.context.is_empty() {
            out.push("--context".into());
            out.push(self.context.clone());
        }
        out.extend(args.iter().cloned());
        out
    }

    fn target(&self, mut args: Vec<String>) -> (String, Vec<String>) {
        let g = self.inner.lock();
        if !g.user.is_empty() {
            args.push("-u".into());
            args.push(g.user.clone());
        }
        (g.container.clone(), args)
    }

    /// Go `Docker.Command`: the argv that runs `script` inside the container via `docker exec -i`.
    pub fn command(&self, script: &str) -> Vec<String> {
        let (c, mut args) = self.target(vec!["exec".into(), "-i".into()]);
        args.extend([c, "sh".into(), "-c".into(), script.into()]);
        self.docker_args(&args)
    }

    /// Starts `script` inside the container with stdin/stdout as a byte stream, e.g. to dial a
    /// helper daemon (`exec helper connect dir`).
    pub fn dial_stdio(&self, script: &str) -> io::Result<Pipe> {
        start_pipe(&self.command(script))
    }

    /// Go `Docker.Terminal`: a command line that opens an interactive shell in the container.
    pub fn terminal(&self, script: &str) -> String {
        let (mut c, mut args) = self.target(vec!["exec".into(), "-it".into()]);
        if c.is_empty() {
            c = "<container>".into();
        }
        args.extend([c, "sh".into(), "-l".into()]);
        if !script.is_empty() {
            args.extend(["-c".into(), script.into()]);
        }
        line(&self.docker_args(&args))
    }

    /// Go `Docker.Detached`: starts `argv` detached inside the container via `docker exec -d`.
    pub fn detached(&self, ctx: &Ctx, argv: &[String]) -> HostResult<()> {
        let (c, mut args) = self.target(vec!["exec".into(), "-d".into()]);
        args.push(c);
        args.extend(argv.iter().cloned());
        let full = self.docker_args(&args);
        let mut cmd = Command::new(&full[0]);
        cmd.args(&full[1..]);
        let r = exec(
            ctx,
            cmd,
            ExecOpts {
                merge: true,
                cancel: CancelBy::Kill,
                ..Default::default()
            },
        );
        match r {
            Ok(o) if o.success() => Ok(()),
            Ok(o) => {
                let err = match &o.status {
                    Ok(s) => sysproc::exit_text(s),
                    Err(e) => e.clone(),
                };
                Err(HostError::Other(format!(
                    "docker exec: {}",
                    first_line(&String::from_utf8_lossy(&o.out), Some(&err))
                )))
            }
            Err(e) => Err(HostError::Other(format!(
                "docker exec: {}",
                spawn_err(&full[0], e)
            ))),
        }
    }

    /// Go `Docker.Begin`: monitors the container in the background, bringing up a dev container
    /// once on start and thereafter only when [`Docker::bring_up`] is called.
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
            .name(format!("docker-keep-{}", self.name))
            .spawn(move || loop {
                let ctx = Ctx::background().with_timeout(Duration::from_secs(5 * 60));
                match me.up(&ctx) {
                    Err(e) => me.set_state(State::Unreachable, &e.to_string()),
                    Ok(()) => me.set_state(State::Connected, ""),
                }
                if is_closed(&me.stop_rx) {
                    me.set_state(State::Unreachable, "disconnected");
                    return;
                }
                select! {
                    recv(me.stop_rx) -> _ => {
                        me.set_state(State::Unreachable, "disconnected");
                        return;
                    }
                    recv(me.retry_rx) -> _ => {}
                    default(me.every) => {}
                }
            })
            .expect("spawn docker keeper");
    }

    /// Go `Docker.BringUp`: asks the keeper to run `devcontainer up` on the next check.
    pub fn bring_up(&self) {
        self.inner.lock().bring_up = true;
        self.reconnect();
    }

    /// Go `Docker.Reconnect`: wakes the keeper to re-check the container now.
    pub fn reconnect(&self) {
        let _ = self.retry_tx.try_send(());
    }

    /// Go `Docker.Close`: stops the background keeper.
    pub fn close(&self) {
        self.inner.lock().stop_tx.take();
    }

    /// Go `Docker.Up`: brings up the dev container when requested and checks that the container
    /// is running via `docker inspect`.
    pub fn up(&self, ctx: &Ctx) -> HostResult<()> {
        let (do_up, known) = {
            let mut g = self.inner.lock();
            let do_up = g.bring_up && !self.folder.is_empty();
            g.bring_up = false;
            let known = !g.container.is_empty();
            (do_up, known)
        };
        if !self.folder.is_empty() && !do_up && !known {
            return Err(HostError::Other(
                "the dev container is not up; Reconnect brings it up".into(),
            ));
        }
        if do_up {
            let mut cmd = Command::new("devcontainer");
            cmd.args(["up", "--workspace-folder", &self.folder]);
            let o = exec(
                ctx,
                cmd,
                ExecOpts {
                    max: -1,
                    cancel: CancelBy::Kill,
                    ..Default::default()
                },
            )
            .map_err(|e| {
                HostError::Other(format!("devcontainer up: {}", spawn_err("devcontainer", e)))
            })?;
            let mut parsed = DevcontainerUp::default();
            for l in o.out.split(|&b| b == b'\n') {
                if let Ok(u) = serde_json::from_slice::<DevcontainerUp>(l) {
                    if !u.outcome.is_empty() {
                        parsed.outcome = u.outcome;
                    }
                    if !u.container.is_empty() {
                        parsed.container = u.container;
                    }
                    if !u.user.is_empty() {
                        parsed.user = u.user;
                    }
                    if !u.workspace.is_empty() {
                        parsed.workspace = u.workspace;
                    }
                    if !u.message.is_empty() {
                        parsed.message = u.message;
                    }
                }
            }
            if parsed.outcome != "success" {
                if !parsed.message.is_empty() {
                    return Err(HostError::Other(format!(
                        "devcontainer up: {}",
                        parsed.message
                    )));
                }
                if !o.success() {
                    let err = match &o.status {
                        Ok(s) => sysproc::exit_text(s),
                        Err(e) => e.clone(),
                    };
                    return Err(HostError::Other(format!("devcontainer up: {err}")));
                }
                return Err(HostError::Other(
                    "devcontainer up did not report a container".into(),
                ));
            }
            let mut g = self.inner.lock();
            g.container = parsed.container;
            g.workspace = parsed.workspace;
            if g.user.is_empty() {
                g.user = parsed.user;
            }
        }
        let c = self.container();
        let argv = self.docker_args(&[
            "inspect".into(),
            "-f".into(),
            "{{.State.Running}}".into(),
            c.clone(),
        ]);
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]);
        let r = exec(
            ctx,
            cmd,
            ExecOpts {
                merge: true,
                cancel: CancelBy::Kill,
                ..Default::default()
            },
        );
        let out = match r {
            Ok(o) if o.success() => String::from_utf8_lossy(&o.out).into_owned(),
            Ok(o) => {
                let err = match &o.status {
                    Ok(s) => sysproc::exit_text(s),
                    Err(e) => e.clone(),
                };
                return Err(HostError::Other(format!(
                    "docker inspect: {}",
                    first_line(&String::from_utf8_lossy(&o.out), Some(&err))
                )));
            }
            Err(e) => {
                return Err(HostError::Other(format!(
                    "docker inspect: {}",
                    spawn_err(&argv[0], e)
                )));
            }
        };
        if out.trim() != "true" {
            if !self.folder.is_empty() {
                return Err(HostError::Other(
                    "the dev container is not running; Reconnect brings it up".into(),
                ));
            }
            return Err(HostError::Other(format!("the container {c} is not running")));
        }
        Ok(())
    }

    fn raw_run(&self, ctx: &Ctx, c: Cmd, script: &str) -> HostResult<CmdResult> {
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
        .map_err(|e| spawn_err(&argv[0], e))?;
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
                "the container did not answer in {}",
                go_duration(timeout)
            )));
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
}

impl Host for Docker {
    fn name(&self) -> &str {
        &self.name
    }

    fn is_local(&self) -> bool {
        false
    }

    fn state(&self) -> State {
        Docker::state(self)
    }

    fn info(&self, ctx: &Ctx) -> HostResult<Info> {
        if let Some(info) = self.inner.lock().info.clone() {
            return Ok(info);
        }
        let r = self.raw_run(
            ctx,
            Cmd {
                timeout: Duration::from_secs(30),
                ..Default::default()
            },
            PROBE_SCRIPT,
        )?;
        if r.code != 0 {
            return Err(HostError::Other(format!(
                "could not read the container's details: {}",
                first_line(&String::from_utf8_lossy(&r.err), None)
            )));
        }
        let got = parse_probe(&String::from_utf8_lossy(&r.out))?;
        self.inner.lock().info = Some(got.clone());
        Ok(got)
    }

    fn run(&self, ctx: &Ctx, c: Cmd) -> HostResult<CmdResult> {
        let path = self.info(ctx).map(|i| i.path).unwrap_or_default();
        let l = exec_line(&c.dir, &c.env, &path, false, &c.argv, "");
        self.raw_run(ctx, c, &l)
    }

    fn start(
        &self,
        _: Spec,
        _: Box<dyn Fn(&[u8]) + Send + Sync>,
    ) -> HostResult<Arc<dyn Proc>> {
        Err(HostError::Offline)
    }

    fn read_file(&self, _: &Ctx, _: &str, _: i64) -> HostResult<Vec<u8>> {
        Err(HostError::Offline)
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
            return Err(HostError::Other(
                String::from_utf8_lossy(&r.err).trim().to_string(),
            ));
        }
        Ok(())
    }

    fn stat(&self, ctx: &Ctx, path: &str) -> HostResult<FileInfo> {
        let q = quote(path);
        let r = self.raw_run(
            ctx,
            Cmd::default(),
            &format!(
                "[ -e {q} ] || exit 44\nstat -L -c '%F|%s|%Y' -- {q} 2>/dev/null || stat -L -f '%HT|%z|%m' -- {q}"
            ),
        )?;
        if r.code == 44 {
            return Err(HostError::NotExist(format!(
                "stat {path}: file does not exist"
            )));
        }
        if r.code != 0 {
            return Err(HostError::Other(format!(
                "stat {path}: {}",
                String::from_utf8_lossy(&r.err).trim()
            )));
        }
        parse_stat(&String::from_utf8_lossy(&r.out))
    }

    fn remove(&self, _: &Ctx, _: &str) -> HostResult<()> {
        Err(HostError::Offline)
    }

    fn remove_all(&self, _: &Ctx, _: &str) -> HostResult<()> {
        Err(HostError::Offline)
    }

    fn mkdir_all(&self, ctx: &Ctx, path: &str, mode: u32) -> HostResult<()> {
        let r = self.raw_run(
            ctx,
            Cmd::default(),
            &format!("mkdir -p -m {} -- {}", octal(mode), quote(path)),
        )?;
        if r.code != 0 {
            return Err(HostError::Other(
                String::from_utf8_lossy(&r.err).trim().to_string(),
            ));
        }
        Ok(())
    }

    fn real_path(&self, _: &Ctx, _: &str) -> HostResult<String> {
        Err(HostError::Offline)
    }

    fn copy_file(&self, _: &Ctx, _: &str, _: &str) -> HostResult<()> {
        Err(HostError::Offline)
    }

    fn temp_file(&self, _: &Ctx, _: &str) -> HostResult<String> {
        Err(HostError::Offline)
    }

    fn read_at(&self, _: &Ctx, _: &str, _: i64, _: usize) -> HostResult<Vec<u8>> {
        Err(HostError::Offline)
    }

    fn append(&self, _: &Ctx, _: &str, _: &[u8]) -> HostResult<()> {
        Err(HostError::Offline)
    }

    fn load(&self, _: &Ctx) -> HostResult<Load> {
        Err(HostError::Offline)
    }

    fn usage(&self, _: &Ctx, _: &[i32]) -> HostResult<HashMap<i32, Usage>> {
        Err(HostError::Offline)
    }

    fn relay(&self, _: &Ctx, _: u16) -> HostResult<u16> {
        Err(HostError::Offline)
    }

    fn as_watcher(&self) -> Option<&dyn Watcher> {
        Some(self)
    }

    fn as_closer(&self) -> Option<&dyn Closer> {
        Some(self)
    }

    fn last_error(&self) -> String {
        Docker::last_error(self)
    }

    fn reconnect(&self) {
        Docker::reconnect(self)
    }

    fn terminal(&self, script: &str) -> Option<String> {
        Some(Docker::terminal(self, script))
    }
}

impl Watcher for Docker {
    fn on_state(&self, f: Box<dyn Fn(State) + Send + Sync>) {
        self.inner.lock().watchers.push(Arc::from(f));
    }
}

impl Closer for Docker {
    fn close(&self) {
        Docker::close(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::time::Instant;

    /// Serializes tests that temporarily adjust `PATH` or `docker_check_every()`.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct PathGuard {
        old_path: Option<String>,
        old_every: Duration,
        _dir: tempfile::TempDir,
        _lock: parking_lot::MutexGuard<'static, ()>,
    }

    impl Drop for PathGuard {
        fn drop(&mut self) {
            set_docker_check_every(self.old_every);
            match &self.old_path {
                Some(p) => std::env::set_var("PATH", p),
                None => std::env::remove_var("PATH"),
            }
        }
    }

    struct ClosingDocker(Arc<Docker>);

    impl Drop for ClosingDocker {
        fn drop(&mut self) {
            let started = self.0.inner.lock().started;
            self.0.close();
            if started {
                let deadline = Instant::now() + Duration::from_secs(10);
                while self.0.last_error() != "disconnected" && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    impl std::ops::Deref for ClosingDocker {
        type Target = Arc<Docker>;
        fn deref(&self) -> &Arc<Docker> {
            &self.0
        }
    }

    fn write_script(dir: &Path, name: &str, body: &str) {
        let p = dir.join(name);
        fs::write(&p, format!("#!/bin/sh\n{body}")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn set_file(dir: &Path, name: &str, s: &str) {
        fs::write(dir.join(name), s).unwrap();
    }

    fn fake_devcontainer() -> (PathGuard, std::path::PathBuf, impl Fn() -> usize) {
        let lock = ENV_LOCK.lock();
        let old_path = std::env::var("PATH").ok();
        let old_every = docker_check_every();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let d = path.to_string_lossy().into_owned();
        write_script(
            &path,
            "devcontainer",
            &format!(
                "echo run >> \"{d}/runs\"\n\
                 if [ \"$(cat \"{d}/ok\")\" = 1 ]; then echo '{{\"outcome\":\"success\",\"containerId\":\"c1\",\"remoteUser\":\"u\",\"remoteWorkspaceFolder\":\"/w\"}}'; else echo '{{\"outcome\":\"error\",\"message\":\"build failed\"}}'; exit 1; fi\n"
            ),
        );
        write_script(&path, "docker", &format!("cat \"{d}/running\"\n"));
        set_file(&path, "ok", "");
        set_file(&path, "running", "");
        let new_path = match &old_path {
            Some(p) => format!("{d}:{p}"),
            None => d,
        };
        std::env::set_var("PATH", new_path);
        let runs_path = path.join("runs");
        let runs = move || {
            fs::read_to_string(&runs_path)
                .map(|s| s.matches("run").count())
                .unwrap_or(0)
        };
        let guard = PathGuard {
            old_path,
            old_every,
            _dir: dir,
            _lock: lock,
        };
        (guard, path, runs)
    }

    // docker_test.go: TestADevContainerIsBroughtUpOnlyAtTheStartAndWhenTheUserAsks
    #[test]
    fn a_dev_container_is_brought_up_only_at_the_start_and_when_the_user_asks() {
        let (_guard, dir, runs) = fake_devcontainer();
        set_docker_check_every(Duration::from_millis(50));
        set_file(&dir, "ok", "0");
        let ws = tempfile::tempdir().unwrap();
        let d = ClosingDocker(Docker::new("dc", "", "", "", ws.path().to_str().unwrap()));
        d.begin();
        let first_deadline = Instant::now() + Duration::from_secs(5);
        while runs() == 0 && Instant::now() < first_deadline {
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            runs(),
            1,
            "a failing devcontainer up ran {} times without a reconnect",
            runs()
        );
        assert_ne!(d.state(), State::Connected, "connected after a failed up");

        set_file(&dir, "ok", "1");
        set_file(&dir, "running", "true\n");
        d.reconnect();
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            runs(),
            1,
            "a reconnect after a wake ran devcontainer up ({} runs)",
            runs()
        );
        d.bring_up();
        let deadline = Instant::now() + Duration::from_secs(5);
        while d.state() != State::Connected {
            assert!(
                Instant::now() < deadline,
                "not connected after a reconnect: {}",
                d.last_error()
            );
            thread::sleep(Duration::from_millis(10));
        }

        set_file(&dir, "running", "false\n");
        thread::sleep(Duration::from_millis(500));
        d.reconnect();
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            runs(),
            2,
            "devcontainer up ran {} times; a stopped container was brought back up",
            runs()
        );
        assert_ne!(d.state(), State::Connected, "connected to a stopped container");
    }

    // docker_test.go: TestTheUserADevContainerReportsIsReadSafelyWhileCommandsAreBuilt
    #[test]
    fn the_user_a_dev_container_reports_is_read_safely_while_commands_are_built() {
        let (_guard, dir, _runs) = fake_devcontainer();
        set_file(&dir, "ok", "1");
        set_file(&dir, "running", "true\n");
        let ws = tempfile::tempdir().unwrap();
        let d = Docker::new("heart-of-gold", "", "", "", ws.path().to_str().unwrap());
        let (tx, rx) = bounded(1);
        let d2 = d.clone();
        thread::spawn(move || {
            let _ = tx.send(d2.up(&Ctx::background()));
        });
        loop {
            match rx.try_recv() {
                Ok(res) => {
                    res.unwrap();
                    break;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    let _ = d.command("true");
                    let _ = d.terminal("");
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => panic!("up thread panicked"),
            }
        }
        let got = d.command("true").join(" ");
        assert!(got.contains("-u u c1"), "command after up: {got}");
        assert_eq!(d.workspace(), "/w");
    }

    #[test]
    fn commands_terminals_and_offline_delegation_match_go() {
        let d = Docker::new("dev", "remote-ctx", "mybox", "alice", "");
        assert_eq!(Host::name(&*d), "dev");
        assert!(!d.is_local());
        assert_eq!(d.context(), "remote-ctx");
        assert_eq!(d.container(), "mybox");
        assert_eq!(d.user(), "alice");
        assert_eq!(d.state(), State::Unreachable);
        assert!(d.as_watcher().is_some());
        assert!(d.as_closer().is_some());

        assert_eq!(
            d.command("echo hi"),
            vec![
                "docker",
                "--context",
                "remote-ctx",
                "exec",
                "-i",
                "-u",
                "alice",
                "mybox",
                "sh",
                "-c",
                "echo hi",
            ]
        );
        assert_eq!(
            d.terminal(""),
            "docker '--context' remote-ctx exec -it -u alice mybox sh -l"
        );
        assert_eq!(
            d.terminal("echo hi"),
            "docker '--context' remote-ctx exec -it -u alice mybox sh -l -c 'echo hi'"
        );

        let empty = Docker::new("dc", "", "", "", "/tmp/proj");
        assert_eq!(empty.terminal(""), "docker exec -it '<container>' sh -l");

        let ctx = Ctx::background();
        assert!(d
            .start(Spec::default(), Box::new(|_| {}))
            .err()
            .unwrap()
            .is_offline());
        assert!(d.read_file(&ctx, "/x", 0).unwrap_err().is_offline());
        assert!(d.remove(&ctx, "/x").unwrap_err().is_offline());
        assert!(d.remove_all(&ctx, "/x").unwrap_err().is_offline());
        assert!(d.real_path(&ctx, "/x").unwrap_err().is_offline());
        assert!(d.copy_file(&ctx, "/x", "/y").unwrap_err().is_offline());
        assert!(d.temp_file(&ctx, "p").unwrap_err().is_offline());
        assert!(d.read_at(&ctx, "/x", 0, 1).unwrap_err().is_offline());
        assert!(d.append(&ctx, "/x", b"").unwrap_err().is_offline());
        assert!(d.load(&ctx).unwrap_err().is_offline());
        assert!(d.usage(&ctx, &[1]).unwrap_err().is_offline());
        assert!(d.relay(&ctx, 1).unwrap_err().is_offline());
    }

    #[test]
    fn container_exec_file_ops_info_and_detached_work_through_fake_docker() {
        let lock = ENV_LOCK.lock();
        let old_path = std::env::var("PATH").ok();
        let old_every = docker_check_every();
        let bin = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let bin_str = bin.path().to_string_lossy().into_owned();
        let work_str = work.path().to_string_lossy().into_owned();
        // Fake docker that translates `docker inspect` and `docker exec [-i|-d] [-u U] C ...`
        // into local execution so we exercise info/run/mkdir_all/write_file/stat/detached end-to-end.
        write_script(
            bin.path(),
            "docker",
            &format!(
                r#"if [ "$1" = inspect ]; then
    cat "{bin_str}/running"
    exit 0
fi
if [ "$1" = exec ]; then
    shift
    mode="$1"; shift
    if [ "$1" = -u ]; then shift; shift; fi
    container="$1"; shift
    if [ "$mode" = -d ]; then
        printf '%s\n' "$@" > "{work_str}/detached.args"
        exit 0
    fi
    SHELL=/bin/sh exec "$@"
fi
exit 1
"#
            ),
        );
        set_file(bin.path(), "running", "true\n");
        let new_path = match &old_path {
            Some(p) => format!("{bin_str}:{p}"),
            None => bin_str,
        };
        std::env::set_var("PATH", new_path);
        let _guard = PathGuard {
            old_path,
            old_every,
            _dir: bin,
            _lock: lock,
        };

        let ctx = Ctx::background();
        let d = Docker::new("box", "", "c1", "", "");
        d.up(&ctx).unwrap();

        let info = d.info(&ctx).unwrap();
        assert!(!info.home.is_empty());
        assert!(info.cores >= 1);

        let sub = format!("{work_str}/a/b");
        d.mkdir_all(&ctx, &sub, 0o755).unwrap();
        let file = format!("{sub}/hello.txt");
        d.write_file(&ctx, &file, b"hello docker", 0o600).unwrap();
        let st = d.stat(&ctx, &file).unwrap();
        assert!(!st.dir);
        assert_eq!(st.size, 12);
        assert!(d.stat(&ctx, &format!("{sub}/missing")).unwrap_err().is_not_exist());

        let r = d
            .run(
                &ctx,
                Cmd {
                    argv: vec!["cat".into(), file],
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(r.code, 0);
        assert_eq!(r.out, b"hello docker");

        d.detached(&ctx, &["echo".into(), "bg".into()]).unwrap();
        assert_eq!(
            fs::read_to_string(work.path().join("detached.args")).unwrap(),
            "echo\nbg\n"
        );

        // Stopped plain container reports its name.
        set_file(_guard._dir.path(), "running", "false\n");
        let err = d.up(&ctx).unwrap_err();
        assert_eq!(err.to_string(), "the container c1 is not running");
    }
}
