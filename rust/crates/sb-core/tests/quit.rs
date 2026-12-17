//! Port of quit_test.go (unix).
#![cfg(unix)]

use crossbeam_channel::{bounded, Receiver};
use parking_lot::Mutex;
use sb_core::proc::Proc;
use sb_core::traits::{Driver, DriverFactory, HostProc, HostState, HostsHub};
use sb_hosts::{HostError, HostResult};
use sb_core::{Agent, Hub, Image, Meta, Pending};
use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let r = unsafe { libc::kill(pid, 0) };
    if r == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

fn read_pid(path: &Path) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(s) = std::fs::read_to_string(path) {
            if s.ends_with('\n') {
                if let Ok(pid) = s.trim().parse::<i32>() {
                    return pid;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{} was never written", path.display());
}

fn gone_within(pid: i32, d: Duration) -> bool {
    let deadline = Instant::now() + d;
    while alive(pid) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

fn write_fake(dir: &Path, script: &str) -> String {
    let bin = dir.join("claude");
    std::fs::write(&bin, format!("#!/bin/sh\n{script}")).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin.to_string_lossy().into_owned()
}

struct ChildHostProc {
    pid: i32,
    stdin: Mutex<Option<std::process::ChildStdin>>,
    done_rx: Receiver<()>,
    kill_delay: Duration,
}

impl ChildHostProc {
    fn spawn(h: &Arc<Hub>, bin: &str, cwd: &str, kill_delay: Duration) -> anyhow::Result<Arc<Self>> {
        let mut cmd = Command::new(bin);
        cmd.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = h.start_process(&mut cmd, false)?;
        let pid = child.id() as i32;
        let stdin = child.stdin.take();
        let (tx, rx) = bounded(1);
        let h2 = h.clone();
        std::thread::spawn(move || {
            let _ = child.wait();
            h2.reaped(pid as u32);
            drop(tx);
        });
        Ok(Arc::new(Self { pid, stdin: Mutex::new(stdin), done_rx: rx, kill_delay }))
    }
}

impl HostProc for ChildHostProc {
    fn write(&self, _line: &[u8]) -> HostResult<()> {
        Ok(())
    }
    fn close_input(&self) -> HostResult<()> {
        self.stdin.lock().take();
        Ok(())
    }
    fn done(&self) -> Receiver<()> {
        self.done_rx.clone()
    }
    fn err(&self) -> Option<HostError> {
        None
    }
    fn stderr(&self) -> String {
        String::new()
    }
    fn kill(&self) {
        if !self.kill_delay.is_zero() {
            std::thread::sleep(self.kill_delay);
        }
        unsafe {
            libc::kill(-self.pid, libc::SIGKILL);
            libc::kill(self.pid, libc::SIGKILL);
        }
    }
    fn pid(&self) -> i32 {
        self.pid
    }
    fn lost(&self) -> bool {
        false
    }
}

struct ShellDriver {
    bin: String,
    kill_delay: Duration,
    set_host_proc: bool,
}

impl Driver for ShellDriver {
    fn launch(&self, a: &Arc<Agent>) -> anyhow::Result<Arc<Proc>> {
        let h = a.hub().unwrap();
        let m = a.meta();
        let hp = ChildHostProc::spawn(&h, &self.bin, &m.cwd, self.kill_delay)?;
        if self.set_host_proc {
            a.mu.lock().meta.host_proc = format!("hp-{}", hp.pid);
        }
        let p = Arc::new(Proc::with_host(&m.host, hp.clone()));
        let (p2, a2) = (p.clone(), a.clone());
        std::thread::spawn(move || {
            let _ = hp.done().recv();
            p2.done.close();
            a2.exited(&p2, None);
        });
        Ok(p)
    }
    fn send(&self, _a: &Arc<Agent>, _text: &str, _imgs: &[Image]) -> anyhow::Result<()> {
        Ok(())
    }
    fn interrupt(&self, _a: &Arc<Agent>) {}
    fn answer(&self, _a: &Arc<Agent>, _p: &Arc<Pending>, _al: bool, _alw: bool, _an: &BTreeMap<String, String>, _r: &str) {}
    fn set_mode(&self, _a: &Arc<Agent>, _mode: &str) {}
    fn set_effort(&self, _a: &Arc<Agent>, _effort: &str) {}
    fn history(&self, _a: &Arc<Agent>) {}
    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct ShellFactory {
    bin: String,
    kill_delay: Duration,
    set_host_proc: bool,
}

impl DriverFactory for ShellFactory {
    fn driver_for(&self, _provider: &str, _cloud: bool, _demo: bool) -> Arc<dyn Driver> {
        Arc::new(ShellDriver {
            bin: self.bin.clone(),
            kill_delay: self.kill_delay,
            set_host_proc: self.set_host_proc,
        })
    }
}

#[test]
fn quitting_mid_turn_ends_the_agent_and_every_command_it_started_promptly() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let dir_s = dir.to_string_lossy().to_string();
    let bin = write_fake(
        dir,
        &format!(
            "trap '' TERM\n\
             sleep 600 &\necho $! > {dir_s}/tool\n\
             perl -e 'use POSIX; POSIX::setsid(); $SIG{{TERM}} = \"IGNORE\"; exec @ARGV' sleep 601 &\necho $! > {dir_s}/detached\n\
             echo $$ > {dir_s}/agent\ncat > /dev/null\nwait\n"
        ),
    );
    let h = Hub::new(BTreeMap::from([("claude".into(), bin.clone())]), "");
    h.install_drivers(Arc::new(ShellFactory { bin, kill_delay: Duration::ZERO, set_host_proc: false }));
    let a = h.new_session(Meta { cwd: dir_s.clone(), mode: "default".into(), ..Default::default() }, false).unwrap();
    let a2 = a.clone();
    std::thread::spawn(move || a2.send("compute the question to the ultimate answer"));

    let mut pids = BTreeMap::new();
    for name in ["agent", "tool", "detached"] {
        pids.insert(name, read_pid(&dir.join(name)));
    }

    let start = Instant::now();
    h.stop_all();
    let took = start.elapsed();

    // Ensure cleanup even on assertion failure.
    for &pid in pids.values() {
        if alive(pid) {
            unsafe { libc::kill(pid, libc::SIGKILL); }
        }
    }
    assert!(took <= Duration::from_secs(3), "StopAll took {took:?}");
    for (name, pid) in pids {
        assert!(gone_within(pid, Duration::from_millis(200)), "the {name} process {pid} is still running after quit");
    }
}

#[test]
fn quitting_ends_a_model_probe_that_has_not_answered() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let dir_s = dir.to_string_lossy().to_string();
    let bin = write_fake(dir, &format!("echo $$ > {dir_s}/probe\nexec sleep 600\n"));
    let h = Hub::new(BTreeMap::from([("claude".into(), bin.clone())]), "");
    let mut cmd = Command::new(&bin);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = h.start_process(&mut cmd, false).unwrap();
    let h2 = h.clone();
    std::thread::spawn(move || {
        let pid = child.id();
        let _ = child.wait();
        h2.reaped(pid);
    });
    let probe = read_pid(&dir.join("probe"));

    let start = Instant::now();
    h.stop_all();
    let took = start.elapsed();
    let gone = gone_within(probe, Duration::from_millis(200));
    if !gone {
        unsafe { libc::kill(probe, libc::SIGKILL); }
    }
    assert!(took <= Duration::from_secs(3), "StopAll took {took:?}");
    assert!(gone, "the model probe {probe} is still running after quit");
}

#[test]
fn quitting_with_nothing_running_is_immediate() {
    let h = Hub::new(BTreeMap::from([("claude".into(), "true".into())]), "");
    let start = Instant::now();
    h.stop_all();
    let took = start.elapsed();
    assert!(took <= Duration::from_millis(100), "StopAll took {took:?} with nothing running");
}

#[test]
fn quitting_ends_sessions_on_a_slow_host_together_not_one_after_another() {
    let bin_dir = tempfile::tempdir().unwrap();
    let bin = write_fake(bin_dir.path(), "echo $$ > pid\nexec sleep 600\n");
    let h = Hub::new(BTreeMap::new(), "");
    // Note: each remote session sleeps 1s on kill(); 3 sessions killed in parallel must finish in < 2s.
    h.install_drivers(Arc::new(ShellFactory {
        bin,
        kill_delay: Duration::from_secs(1),
        set_host_proc: false,
    }));

    let mut cwds = Vec::new();
    let mut pids = BTreeMap::new();
    for title in ["arthur", "ford", "trillian"] {
        let cwd = tempfile::tempdir().unwrap();
        let a = h
            .new_session(
                Meta {
                    title: title.into(),
                    cwd: cwd.path().to_string_lossy().into(),
                    host: "magrathea".into(),
                    mode: "default".into(),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let a2 = a.clone();
        std::thread::spawn(move || a2.send("what do you get if you multiply six by nine"));
        pids.insert(title, read_pid(&cwd.path().join("pid")));
        cwds.push(cwd);
    }
    // Remove local pids from h.procs so only the remote kill_threads path kills them (like a real remote host).
    h.procs.lock().clear();

    let start = Instant::now();
    h.stop_all();
    let took = start.elapsed();
    for &pid in pids.values() {
        if alive(pid) {
            unsafe { libc::kill(pid, libc::SIGKILL); }
        }
    }
    assert!(took <= Duration::from_secs(2), "StopAll took {took:?} for three sessions (expected parallel kills)");
    for (name, pid) in pids {
        assert!(gone_within(pid, Duration::from_secs(1)), "{name}'s process {pid} is still running after quit");
    }
}

struct KeepingHostHub {
    host: String,
    detached: Mutex<BTreeSet<String>>,
}

impl HostsHub for KeepingHostHub {
    fn host_state(&self, _name: &str) -> HostState {
        HostState::Connected
    }
    fn keeps_running(&self, m: &Meta) -> bool {
        m.host == self.host && !m.host_proc.is_empty()
    }
    fn detach_kept(&self, kept: &BTreeSet<String>) {
        *self.detached.lock() = kept.clone();
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[test]
fn a_session_stopped_just_before_quitting_ends_on_a_host_that_keeps_the_others() {
    let bin_dir = tempfile::tempdir().unwrap();
    let bin = write_fake(bin_dir.path(), "echo $$ > pid\nexec sleep 600\n");
    let h = Hub::new(BTreeMap::new(), "");
    let hh = Arc::new(KeepingHostHub { host: "heart-of-gold".into(), detached: Mutex::new(BTreeSet::new()) });
    h.install_hosts(hh.clone());
    h.install_drivers(Arc::new(ShellFactory { bin, kill_delay: Duration::ZERO, set_host_proc: true }));

    let mut cwds = Vec::new();
    let mut pids = BTreeMap::new();
    for title in ["zaphod", "marvin"] {
        let cwd = tempfile::tempdir().unwrap();
        let a = h
            .new_session(
                Meta {
                    title: title.into(),
                    cwd: cwd.path().to_string_lossy().into(),
                    host: "heart-of-gold".into(),
                    mode: "default".into(),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let a2 = a.clone();
        std::thread::spawn(move || a2.send("sleep"));
        pids.insert(title, read_pid(&cwd.path().join("pid")));
        cwds.push(cwd);
    }
    // Wait until both sessions have host_proc set.
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.agents().iter().any(|a| a.snapshot().meta.host_proc.is_empty()) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    // Clear local procs tracking because these represent remote helper processes.
    h.procs.lock().clear();

    for a in h.agents() {
        if a.snapshot().meta.title == "zaphod" {
            a.stop();
        }
    }
    h.stop_all();

    let zaphod_gone = gone_within(pids["zaphod"], Duration::from_secs(2));
    let marvin_alive = alive(pids["marvin"]);
    // Clean up marvin's kept sleeper process now that we asserted it survived quit.
    unsafe {
        libc::kill(-pids["marvin"], libc::SIGKILL);
        libc::kill(pids["marvin"], libc::SIGKILL);
        libc::kill(-pids["zaphod"], libc::SIGKILL);
        libc::kill(pids["zaphod"], libc::SIGKILL);
    }
    assert!(zaphod_gone, "the stopped session's process {} still runs", pids["zaphod"]);
    assert!(marvin_alive, "the session the host keeps was ended");
    assert!(hh.detached.lock().contains("heart-of-gold"));
}
