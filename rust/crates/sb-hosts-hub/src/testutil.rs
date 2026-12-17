//! Test doubles: an `sb_hosts::Host` backed by this machine's files and processes, with
//! switches for the behaviours the Go tests get by embedding `host.Local`.

#![allow(dead_code)]

use crate::interfaces::{HostFactory, HostServices};
use parking_lot::Mutex;
use sb_core::types::{HostConfig, Meta, Settings};
use sb_core::{Agent, AgentInner, Hub};
use sb_hosts::{Closer, Cmd, CmdResult, Ctx, FileInfo, Host, HostError, HostResult, HostdExt, Info, Load, Proc, Spec, State, Usage, Watcher};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

pub type RunHook = Box<dyn Fn(&Cmd) -> Option<HostResult<CmdResult>> + Send + Sync>;
pub type StateWatcher = Box<dyn Fn(State) + Send + Sync>;

/// A fake `hostd.Host` (helper client).
#[derive(Default)]
pub struct FakeHelper {
    pub build: String,
    pub forgotten: Mutex<Vec<String>>,
    pub forget_err: Mutex<Option<fn() -> HostError>>,
    pub idle_kill: Mutex<Option<Duration>>,
    pub tuned: Mutex<Option<(Duration, Option<String>)>>,
    pub suspended: AtomicBool,
    pub resumed: AtomicUsize,
}

impl HostdExt for FakeHelper {
    fn daemon_build(&self) -> String {
        self.build.clone()
    }
    fn proc_count(&self) -> usize {
        0
    }
    fn set_idle_kill(&self, d: Duration) {
        *self.idle_kill.lock() = Some(d);
    }
    fn forget(&self, _: &Ctx, proc_id: &str) -> HostResult<()> {
        if let Some(f) = *self.forget_err.lock() {
            return Err(f());
        }
        self.forgotten.lock().push(proc_id.to_string());
        Ok(())
    }
    fn suspend(&self) {
        self.suspended.store(true, Ordering::SeqCst);
    }
    fn resume(&self) {
        self.resumed.fetch_add(1, Ordering::SeqCst);
        self.suspended.store(false, Ordering::SeqCst);
    }
    fn suspended(&self) -> bool {
        self.suspended.load(Ordering::SeqCst)
    }
    fn refresh(&self) {}
    fn tune_underlying_ssh(&self, idle: Duration, wake: Option<String>) {
        *self.tuned.lock() = Some((idle, wake));
    }
}

/// A host on this machine (Go `host.Local`) with overridable name, state and calls.
pub struct TestHost {
    pub name: String,
    pub local: bool,
    pub state: Mutex<State>,
    pub info: Option<Info>,
    pub stat_err: Option<fn() -> HostError>,
    pub run_err: Option<String>,
    pub run_hook: Option<RunHook>,
    pub appended: AtomicUsize,
    pub last_error: Mutex<String>,
    pub watch: bool,
    pub watchers: Mutex<Vec<StateWatcher>>,
    pub closer: bool,
    pub closed: AtomicUsize,
    pub helper: Option<FakeHelper>,
    pub tuned: Mutex<Option<(Duration, Option<String>)>>,
    pub reconnects: AtomicUsize,
    /// When set, a state change after `resume` (for wake tests).
    pub connect_on_resume: bool,
}

impl TestHost {
    pub fn new(name: &str) -> TestHost {
        TestHost {
            name: name.to_string(),
            local: false,
            state: Mutex::new(State::Connected),
            info: None,
            stat_err: None,
            run_err: None,
            run_hook: None,
            appended: AtomicUsize::new(0),
            last_error: Mutex::new(String::new()),
            watch: false,
            watchers: Mutex::new(Vec::new()),
            closer: false,
            closed: AtomicUsize::new(0),
            helper: None,
            tuned: Mutex::new(None),
            reconnects: AtomicUsize::new(0),
            connect_on_resume: false,
        }
    }
    /// This machine (Go `&host.Local{}`).
    pub fn here() -> TestHost {
        TestHost { local: true, ..TestHost::new("") }
    }
    pub fn local(mut self) -> Self {
        self.local = true;
        self
    }
    pub fn with_state(self, st: State) -> Self {
        *self.state.lock() = st;
        self
    }
    pub fn info(mut self, info: Info) -> Self {
        self.info = Some(info);
        self
    }
    pub fn stat_fails(mut self, f: fn() -> HostError) -> Self {
        self.stat_err = Some(f);
        self
    }
    pub fn run_fails(mut self, msg: &str) -> Self {
        self.run_err = Some(msg.to_string());
        self
    }
    pub fn run_hook(mut self, f: impl Fn(&Cmd) -> Option<HostResult<CmdResult>> + Send + Sync + 'static) -> Self {
        self.run_hook = Some(Box::new(f));
        self
    }
    pub fn watching(mut self) -> Self {
        self.watch = true;
        self
    }
    pub fn closing(mut self) -> Self {
        self.closer = true;
        self
    }
    pub fn helper(mut self, build: &str) -> Self {
        self.helper = Some(FakeHelper { build: build.to_string(), ..Default::default() });
        self
    }
    pub fn last_error(self, why: &str) -> Self {
        *self.last_error.lock() = why.to_string();
        self
    }
    pub fn arc(self) -> Arc<TestHost> {
        Arc::new(self)
    }
    /// Change the state and tell the watchers.
    pub fn set_state(&self, st: State) {
        *self.state.lock() = st;
        for w in self.watchers.lock().iter() {
            w(st);
        }
    }
    pub fn fake_helper(&self) -> &FakeHelper {
        self.helper.as_ref().expect("a helper host")
    }
}

fn io<T>(r: std::io::Result<T>) -> HostResult<T> {
    r.map_err(HostError::from)
}

fn ctx_ok(ctx: &Ctx) -> HostResult<()> {
    match ctx.err() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

impl Host for TestHost {
    fn name(&self) -> &str {
        &self.name
    }
    fn is_local(&self) -> bool {
        self.local
    }
    fn state(&self) -> State {
        *self.state.lock()
    }
    fn info(&self, _: &Ctx) -> HostResult<Info> {
        if let Some(i) = &self.info {
            return Ok(i.clone());
        }
        Ok(Info {
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            home: std::env::var("HOME").unwrap_or_default(),
            temp: std::env::temp_dir().to_string_lossy().into_owned(),
            ..Default::default()
        })
    }
    fn run(&self, ctx: &Ctx, c: Cmd) -> HostResult<CmdResult> {
        ctx_ok(ctx)?;
        if let Some(h) = &self.run_hook {
            if let Some(r) = h(&c) {
                return r;
            }
        }
        if let Some(e) = &self.run_err {
            return Err(HostError::Other(e.clone()));
        }
        let mut cmd = std::process::Command::new(&c.argv[0]);
        cmd.args(&c.argv[1..]);
        if !c.dir.is_empty() {
            cmd.current_dir(&c.dir);
        }
        for kv in &c.env {
            if let Some((k, v)) = kv.split_once('=') {
                cmd.env(k, v);
            }
        }
        cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let mut child = io(cmd.spawn())?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&c.stdin);
        }
        let out = io(child.wait_with_output())?;
        Ok(CmdResult { out: out.stdout, err: out.stderr, code: out.status.code().unwrap_or(-1), cut: false })
    }
    fn start(&self, _: Spec, _: Box<dyn Fn(&[u8]) + Send + Sync>) -> HostResult<Arc<dyn Proc>> {
        Err(HostError::Other("start is not supported by the test host".into()))
    }
    fn read_file(&self, _: &Ctx, path: &str, max: i64) -> HostResult<Vec<u8>> {
        let mut b = io(std::fs::read(path))?;
        if max > 0 && b.len() as i64 > max {
            b.truncate(max as usize);
        }
        Ok(b)
    }
    fn write_file(&self, _: &Ctx, path: &str, data: &[u8], mode: u32) -> HostResult<()> {
        io(std::fs::write(path, data))?;
        set_mode(path, mode)
    }
    fn stat(&self, _: &Ctx, path: &str) -> HostResult<FileInfo> {
        if let Some(f) = self.stat_err {
            return Err(f());
        }
        let m = io(std::fs::metadata(path))?;
        Ok(FileInfo { dir: m.is_dir(), size: m.len() as i64, mod_time: m.modified().unwrap_or(UNIX_EPOCH) })
    }
    fn remove(&self, _: &Ctx, path: &str) -> HostResult<()> {
        match std::fs::symlink_metadata(path) {
            Ok(m) if m.is_dir() => io(std::fs::remove_dir(path)),
            _ => io(std::fs::remove_file(path)),
        }
    }
    fn remove_all(&self, _: &Ctx, path: &str) -> HostResult<()> {
        let r = match std::fs::symlink_metadata(path) {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
            Ok(_) => std::fs::remove_file(path),
            Err(e) => Err(e),
        };
        match r {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => io(r),
        }
    }
    fn mkdir_all(&self, _: &Ctx, path: &str, mode: u32) -> HostResult<()> {
        io(std::fs::create_dir_all(path))?;
        set_mode(path, mode)
    }
    fn real_path(&self, _: &Ctx, path: &str) -> HostResult<String> {
        Ok(io(std::fs::canonicalize(path))?.to_string_lossy().into_owned())
    }
    fn copy_file(&self, _: &Ctx, src: &str, dst: &str) -> HostResult<()> {
        io(std::fs::copy(src, dst)).map(|_| ())
    }
    fn temp_file(&self, _: &Ctx, prefix: &str) -> HostResult<String> {
        let f = io(tempfile::Builder::new().prefix(prefix).tempfile())?;
        let (_, p) = f.keep().map_err(|e| HostError::Other(e.to_string()))?;
        Ok(p.to_string_lossy().into_owned())
    }
    fn read_at(&self, _: &Ctx, path: &str, off: i64, n: usize) -> HostResult<Vec<u8>> {
        let mut f = io(std::fs::File::open(path))?;
        io(f.seek(SeekFrom::Start(off as u64)))?;
        let mut b = Vec::with_capacity(n);
        io(f.take(n as u64).read_to_end(&mut b))?;
        Ok(b)
    }
    fn append(&self, _: &Ctx, path: &str, data: &[u8]) -> HostResult<()> {
        self.appended.fetch_add(data.len(), Ordering::SeqCst);
        let mut f = io(std::fs::OpenOptions::new().create(true).append(true).open(path))?;
        io(f.write_all(data))
    }
    fn load(&self, _: &Ctx) -> HostResult<Load> {
        Ok(Load { cores: 8, load1: 1.5, ..Default::default() })
    }
    fn usage(&self, _: &Ctx, _: &[i32]) -> HostResult<HashMap<i32, Usage>> {
        Ok(HashMap::new())
    }
    fn relay(&self, _: &Ctx, port: u16) -> HostResult<u16> {
        Ok(port)
    }
    fn as_watcher(&self) -> Option<&dyn Watcher> {
        self.watch.then_some(self as &dyn Watcher)
    }
    fn as_closer(&self) -> Option<&dyn Closer> {
        self.closer.then_some(self as &dyn Closer)
    }
    fn last_error(&self) -> String {
        self.last_error.lock().clone()
    }
    fn reconnect(&self) {
        self.reconnects.fetch_add(1, Ordering::SeqCst);
    }
    fn as_hostd(&self) -> Option<&dyn HostdExt> {
        self.helper.as_ref().map(|h| h as &dyn HostdExt)
    }
    fn tune_ssh(&self, idle: Duration, wake: Option<String>) {
        *self.tuned.lock() = Some((idle, wake));
    }
}

impl Watcher for TestHost {
    fn on_state(&self, f: Box<dyn Fn(State) + Send + Sync>) {
        self.watchers.lock().push(f);
    }
}

impl Closer for TestHost {
    fn close(&self) {
        self.closed.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(unix)]
fn set_mode(path: &str, mode: u32) -> HostResult<()> {
    use std::os::unix::fs::PermissionsExt;
    io(std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)))
}
#[cfg(not(unix))]
fn set_mode(_: &str, _: u32) -> HostResult<()> {
    Ok(())
}

/// A factory that hands out `TestHost`s and records what it was asked.
#[derive(Default)]
pub struct TestFactory {
    pub made: Mutex<Vec<String>>,
    pub begun: Mutex<Vec<String>>,
    pub inherited: Mutex<Vec<(String, String)>>,
    /// Hosts to hand out by name instead of a fresh one.
    pub hosts: Mutex<HashMap<String, Arc<TestHost>>>,
    pub preset_err: Mutex<Option<String>>,
}

impl TestFactory {
    fn host(&self, name: &str, what: &str) -> Arc<TestHost> {
        self.made.lock().push(format!("{what}:{name}"));
        self.hosts.lock().get(name).cloned().unwrap_or_else(|| TestHost::new(name).watching().closing().arc())
    }
}

impl HostFactory for TestFactory {
    fn preset_host(&self, c: &HostConfig) -> anyhow::Result<Arc<dyn Host>> {
        if let Some(e) = self.preset_err.lock().clone() {
            anyhow::bail!(e);
        }
        Ok(self.host(&c.name, "preset"))
    }
    fn ssh_host(&self, name: &str, target: &str, _opts: &[String], wake: &str) -> Arc<dyn Host> {
        self.host(name, &format!("ssh({target},{wake})"))
    }
    fn with_helper(&self, base: Arc<dyn Host>, _c: &HostConfig) -> Arc<dyn Host> {
        base
    }
    fn container_host(&self, c: &HostConfig) -> anyhow::Result<Arc<dyn Host>> {
        Ok(self.host(&c.name, &c.kind))
    }
    fn inherit(&self, next: &Arc<dyn Host>, prev: &Arc<dyn Host>) {
        self.inherited.lock().push((next.name().to_string(), prev.as_hostd().map(|h| h.daemon_build()).unwrap_or_default()));
    }
    fn begin(&self, h: &Arc<dyn Host>) {
        self.begun.lock().push(h.name().to_string());
    }
}

/// Services that record the up-calls they get.
#[derive(Default)]
pub struct TestServices {
    pub calls: Mutex<Vec<String>>,
    pub claude: AtomicBool,
    pub transcript: Mutex<Option<Vec<u8>>>,
    pub replayed: Mutex<Vec<Vec<u8>>>,
    pub end_without_helper: Mutex<Vec<anyhow::Result<()>>>,
    pub old_helpers: Mutex<HashMap<String, Arc<TestHost>>>,
    pub closed_old: Mutex<Vec<String>>,
    pub logs: Mutex<Vec<String>>,
    pub confirmed: Mutex<Vec<(String, usize)>>,
}

impl TestServices {
    pub fn note(&self, s: impl Into<String>) {
        self.calls.lock().push(s.into());
    }
    pub fn called(&self, s: &str) -> bool {
        self.calls.lock().iter().any(|c| c == s)
    }
    /// Wait up to two seconds for a call made on another thread.
    pub fn wait_for(&self, s: &str) -> bool {
        wait_until(|| self.called(s))
    }
}

pub fn wait_until(mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..400 {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    f()
}

impl HostServices for TestServices {
    fn refresh_branch(&self, a: &Arc<Agent>) {
        self.note(format!("refresh_branch:{}", a.meta().title));
    }
    fn refresh_changes(&self, _: &Arc<Hub>, a: &Arc<Agent>) {
        self.note(format!("refresh_changes:{}", a.meta().title));
    }
    fn check_dispatcher(&self, _: &Arc<Hub>) {
        self.note("check_dispatcher");
    }
    fn load_host_models(&self, _: &Arc<Hub>, on: &str) {
        self.note(format!("load_host_models:{on}"));
    }
    fn read_codex_limits(&self, _: &Arc<Hub>, on: &str) {
        self.note(format!("read_codex_limits:{on}"));
    }
    fn read_claude_limits(&self, _: &Arc<Hub>, on: &str) {
        self.note(format!("read_claude_limits:{on}"));
    }
    fn confirm_reconnect(&self, _: &Arc<Hub>, on: &str, list: Vec<Arc<Agent>>) {
        self.confirmed.lock().push((on.to_string(), list.len()));
    }
    fn flush_reports(&self, _: &Arc<Hub>) {
        self.note("flush_reports");
    }
    fn is_claude_driver(&self, _: &Arc<Agent>) -> bool {
        self.claude.load(Ordering::SeqCst)
    }
    fn claude_transcript(&self, _: &Arc<Hub>, _: &Meta) -> anyhow::Result<Vec<u8>> {
        self.transcript.lock().clone().ok_or_else(|| anyhow::anyhow!("no transcript"))
    }
    fn claude_replay(&self, a: &mut AgentInner, transcript: &[u8]) {
        self.replayed.lock().push(transcript.to_vec());
        a.state = sb_core::types::State::Done;
        a.activity = "replayed".into();
        a.entries.push(Default::default());
    }
    fn load_of(&self, _: &Arc<Hub>, on: &str) -> anyhow::Result<String> {
        Ok(format!("load of {}", if on.is_empty() { "here" } else { on }))
    }
    fn end_without_helper(&self, _: &Arc<Hub>, on: &str, reference: &str) -> anyhow::Result<()> {
        self.note(format!("end_without_helper:{on}:{reference}"));
        let mut q = self.end_without_helper.lock();
        if q.is_empty() {
            Ok(())
        } else {
            q.remove(0)
        }
    }
    fn old_helper(&self, _: &Arc<Hub>, _: &Ctx, _: &Arc<dyn Host>, build: &str) -> anyhow::Result<Arc<dyn Host>> {
        match self.old_helpers.lock().get(build) {
            Some(h) => Ok(h.clone()),
            None => Err(anyhow::Error::new(crate::NoHelper)),
        }
    }
    fn close_old_helper(&self, _: &Arc<Hub>, old: Arc<dyn Host>) {
        self.closed_old.lock().push(old.as_hostd().map(|h| h.daemon_build()).unwrap_or_default());
    }
    fn log(&self, msg: &str) {
        self.logs.lock().push(msg.to_string());
    }
}

/// A hub with no state file.
pub fn new_hub() -> Arc<Hub> {
    Hub::new(BTreeMap::new(), "")
}

pub struct Rig {
    pub hub: Arc<Hub>,
    pub hosts: Arc<crate::Hosts>,
    pub factory: Arc<TestFactory>,
    pub services: Arc<TestServices>,
}

/// A hub with `Hosts` installed, this machine as a `TestHost`, and fast retries.
pub fn rig() -> Rig {
    let hub = new_hub();
    let factory = Arc::new(TestFactory::default());
    let services = Arc::new(TestServices::default());
    let config = crate::HostsConfig {
        retry_delay: Duration::from_millis(30),
        host_retry_delay: Duration::from_millis(30),
        wake_timeout: Duration::from_secs(2),
    };
    let hosts = crate::Hosts::with_config(&hub, TestHost::here().arc(), factory.clone(), services.clone(), config);
    hub.install_hosts(hosts.clone());
    Rig { hub, hosts, factory, services }
}

impl Rig {
    pub fn set_hosts(&self, list: Vec<HostConfig>) {
        self.hub.mu.lock().settings.hosts = list;
    }
    pub fn settings(&self, f: impl FnOnce(&mut Settings)) {
        f(&mut self.hub.mu.lock().settings);
    }
    pub fn put(&self, h: Arc<TestHost>) {
        self.hosts.registry.put(h, None);
    }
    pub fn agent(&self, m: Meta) -> Arc<Agent> {
        let a = Agent::new(Arc::downgrade(&self.hub), m);
        self.hub.mu.lock().agents.push(a.clone());
        a
    }
}

pub fn ssh(name: &str, target: &str) -> HostConfig {
    HostConfig { name: name.into(), kind: "ssh".into(), target: target.into(), ..Default::default() }
}

/// Run a shell line in `dir` on this machine.
pub fn sh(dir: &std::path::Path, script: &str) -> String {
    let out = std::process::Command::new("sh").arg("-c").arg(script).current_dir(dir).output().expect("sh");
    assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A git repository with one commit on `main`.
pub fn git_repo(dir: &std::path::Path) {
    sh(dir, "git init -q -b main && git config user.email t@t && git config user.name t && echo a > f && git add f && git commit -qm init");
}
