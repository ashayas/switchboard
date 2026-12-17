//! Complete port of Go `hostd/main_test.go`, `hostd/hostd_test.go` (22 tests),
//! and `hostd/server_test.go` (15 tests).

#![cfg(unix)]

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError};
use parking_lot::Mutex;

use sb_hosts::{Closer, Cmd, Ctx, Host as HostTrait, HostError, HostdExt, Proc, Spec, State, Watcher};

use crate::client::{CProc, Client, Host, HEARTBEAT_EVERY};
use crate::gojson;
use crate::http_relay::{read_http_request, send_local_http, write_http_response, MAX_RELAY_BODY};
use crate::local::LocalHost;
use crate::proto::{build_of, slim_input, HttpReq, HttpRes, Msg, ProcInfo, StartArgs, StartRes};
use crate::repo::{checkpoint_ref, RepoOps};
use crate::server::{
    set_before_start, socket_dir, socket_path, SConn, SProc, Server, RELAY_HOLD, WRITE_TIMEOUT,
};
use crate::transport::{mem_pipe, DiscardTransport, MemPipeEnd, Transport, UnixTransport, WireLineReader, TransportReader};

// ---------------------------------------------------------------------------
// Port of main_test.go (`endLeftDaemons` + test dir prefix)
// ---------------------------------------------------------------------------

fn test_dir_prefix() -> String {
    format!("sbhd{}-", std::process::id())
}

static CLEANUP_ONCE: Once = Once::new();

fn end_left_daemons() {
    CLEANUP_ONCE.call_once(|| {
        let Ok(rd) = fs::read_dir("/tmp") else {
            return;
        };
        let mut dirs = Vec::new();
        for entry in rd.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if s.starts_with("sbhd") && s.contains('-') {
                dirs.push(entry.path());
            }
        }
        if dirs.is_empty() {
            return;
        }
        let Ok(out) = Command::new("ps").args(["-Ao", "pid=,ppid=,args="]).output() else {
            return;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        let mut procs: Vec<(i32, i32, String)> = Vec::new();
        for line in text.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 3 {
                continue;
            }
            if let (Ok(pid), Ok(ppid)) = (f[0].parse::<i32>(), f[1].parse::<i32>()) {
                procs.push((pid, ppid, f[2..].join(" ")));
            }
        }
        for dir in dirs {
            let base = dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let owner = base
                .strip_prefix("sbhd")
                .and_then(|s| s.split('-').next())
                .and_then(|s| s.parse::<i32>().ok());
            let Some(owner_pid) = owner else {
                continue;
            };
            if unsafe { libc::kill(owner_pid, 0) } == 0 {
                continue;
            }
            let suffix = format!(" {}", dir.display());
            for (pid, _, args) in &procs {
                if !args.ends_with(&suffix) {
                    continue;
                }
                for (cpid, cppid, _) in &procs {
                    if *cppid == *pid {
                        unsafe {
                            libc::kill(*cpid, libc::SIGKILL);
                        }
                    }
                }
                unsafe {
                    libc::kill(*pid, libc::SIGKILL);
                }
            }
            let _ = fs::remove_dir_all(&dir);
        }
    });
}

// Global mutexes for tests that mutate process-wide environment or global knobs.
static ENV_LOCK: Mutex<()> = Mutex::new(());
static HEARTBEAT_LOCK: Mutex<()> = Mutex::new(());
static RELAY_HOLD_LOCK: Mutex<()> = Mutex::new(());
static WRITE_TIMEOUT_LOCK: Mutex<()> = Mutex::new(());
static BEFORE_START_LOCK: Mutex<()> = Mutex::new(());

static HELPER_BIN: OnceLock<PathBuf> = OnceLock::new();

fn helper_bin() -> &'static PathBuf {
    HELPER_BIN.get_or_init(|| {
        end_left_daemons();
        // 1. Check CARGO_BIN_EXE_switchboard-hostd if set.
        if let Ok(p) = std::env::var("CARGO_BIN_EXE_switchboard-hostd") {
            let pb = PathBuf::from(p);
            if pb.exists() {
                return pb;
            }
        }
        // 2. Check sibling of `deps/` directory where `cargo test` puts the unit test binary.
        if let Ok(exe) = std::env::current_exe() {
            if let Some(deps) = exe.parent() {
                if let Some(profile_dir) = deps.parent() {
                    let cand = profile_dir.join("switchboard-hostd");
                    if cand.exists() {
                        return cand;
                    }
                }
            }
        }
        // 3. Fallback: build `switchboard-hostd` explicitly.
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let status = Command::new("cargo")
            .args([
                "build",
                "--manifest-path",
                &manifest.to_string_lossy(),
                "--bin",
                "switchboard-hostd",
            ])
            .status()
            .expect("failed to invoke cargo build for switchboard-hostd");
        assert!(status.success(), "cargo build --bin switchboard-hostd failed");
        let exe = std::env::current_exe().unwrap();
        exe.parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("switchboard-hostd")
    })
}

fn make_tmp_sbhd_dir() -> PathBuf {
    end_left_daemons();
    let dir = tempfile::Builder::new()
        .prefix(&test_dir_prefix())
        .tempdir_in("/tmp")
        .expect("mkdtemp in /tmp");
    dir.keep()
}

// ---------------------------------------------------------------------------
// PipeTransport + LocalHelper fixture (from hostd_test.go)
// ---------------------------------------------------------------------------

struct ChildPipe {
    child: Mutex<Child>,
    stdout: Mutex<ChildStdout>,
    stdin: Mutex<Option<ChildStdin>>,
    blackhole: Arc<AtomicBool>,
}

impl Transport for ChildPipe {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.stdout.lock().read(buf)
    }

    fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        if self.blackhole.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut g = self.stdin.lock();
        let Some(stdin) = g.as_mut() else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"));
        };
        stdin.write_all(buf)
    }

    fn flush(&self) -> io::Result<()> {
        if self.blackhole.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut g = self.stdin.lock();
        if let Some(stdin) = g.as_mut() {
            stdin.flush()?;
        }
        Ok(())
    }

    fn close(&self) {
        let _ = self.stdin.lock().take();
        let mut c = self.child.lock();
        let _ = c.kill();
        let _ = c.wait();
    }
}

impl Drop for ChildPipe {
    fn drop(&mut self) {
        self.close();
    }
}

struct HelperFixture {
    host: Host,
    dir: PathBuf,
    bin: PathBuf,
    refuse: Arc<Mutex<bool>>,
    last: Arc<Mutex<Option<Arc<ChildPipe>>>>,
    blackhole: Arc<AtomicBool>,
}

impl HelperFixture {
    fn new() -> Self {
        let bin = helper_bin().clone();
        let dir = make_tmp_sbhd_dir();
        let refuse = Arc::new(Mutex::new(false));
        let last: Arc<Mutex<Option<Arc<ChildPipe>>>> = Arc::new(Mutex::new(None));
        let blackhole = Arc::new(AtomicBool::new(false));

        let bin_d = bin.clone();
        let dir_d = dir.clone();
        let refuse_d = refuse.clone();
        let last_d = last.clone();
        let bh_d = blackhole.clone();

        let dial = Arc::new(move |_ctx: &Ctx| -> sb_hosts::HostResult<Arc<dyn Transport>> {
            if *refuse_d.lock() {
                return Err(HostError::Other("refused".into()));
            }
            let mut child = Command::new(&bin_d)
                .args(["connect", &dir_d.to_string_lossy()])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(HostError::from)?;
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            let pipe = Arc::new(ChildPipe {
                child: Mutex::new(child),
                stdout: Mutex::new(stdout),
                stdin: Mutex::new(Some(stdin)),
                blackhole: bh_d.clone(),
            });
            *last_d.lock() = Some(pipe.clone());
            Ok(pipe)
        });

        let data = fs::read(&bin).expect("read helper bin");
        let host = Host::new(
            "local",
            Arc::new(LocalHost::new()),
            build_of(&data),
            Some(dial),
        );
        host.begin();
        wait_state(&host, State::Connected);
        Self {
            host,
            dir,
            bin,
            refuse,
            last,
            blackhole,
        }
    }

    fn drop_link(&self, away: bool) {
        *self.refuse.lock() = away;
        let last = self.last.lock().clone();
        if away {
            if let Some(p) = last {
                p.close();
            }
        } else {
            self.host.reconnect();
        }
    }
}

impl Drop for HelperFixture {
    fn drop(&mut self) {
        self.host.close();
        let pattern = format!("{} daemon {}", self.bin.display(), self.dir.display());
        if let Ok(out) = Command::new("pgrep").args(["-f", &pattern]).output() {
            for f in String::from_utf8_lossy(&out.stdout).split_whitespace() {
                if let Ok(pid) = f.parse::<i32>() {
                    unsafe {
                        libc::kill(pid, libc::SIGKILL);
                    }
                }
            }
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn wait_state(h: &Host, want: State) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while h.state() != want {
        assert!(
            Instant::now() < deadline,
            "state {}, want {}: {}",
            h.state(),
            want,
            h.last_error()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Clone, Default)]
struct Lines {
    got: Arc<Mutex<Vec<String>>>,
}

impl Lines {
    fn callback(&self) -> Box<dyn Fn(&[u8]) + Send + Sync> {
        let got = self.got.clone();
        Box::new(move |b: &[u8]| {
            got.lock().push(String::from_utf8_lossy(b).into_owned());
        })
    }

    fn wait(&self, n: usize) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let got = self.got.lock().clone();
            if got.len() >= n {
                return got;
            }
            assert!(
                Instant::now() < deadline,
                "got {} lines, want {}: {:?}",
                got.len(),
                n,
                got
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn wait_closed(rx: &Receiver<()>, timeout: Duration, msg: &str) {
    match rx.recv_timeout(timeout) {
        Ok(()) | Err(RecvTimeoutError::Disconnected) => {}
        Err(RecvTimeoutError::Timeout) => panic!("{msg}"),
    }
}

fn post_json(port: u16, path: &str, body: &str) -> HttpRes {
    send_local_http(
        port,
        &HttpReq {
            method: "POST".into(),
            path: path.into(),
            content_type: "application/json".into(),
            accept: String::new(),
            body: body.as_bytes().to_vec(),
        },
        path,
        Duration::from_secs(30),
        MAX_RELAY_BODY,
    )
    .expect("http post")
}

// ===========================================================================
// Port of hostd_test.go (all 22 tests)
// ===========================================================================

#[test]
fn test_a_process_keeps_running_through_a_dropped_pipe_and_replays_what_it_missed() {
    let fx = HelperFixture::new();
    let l = Lines::default();
    let p = fx
        .host
        .start_proc(
            Spec {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    r#"echo first; while read x; do echo "got $x"; done"#.into(),
                ],
                ..Default::default()
            },
            l.callback(),
        )
        .unwrap();
    l.wait(1);
    fx.drop_link(true);
    wait_state(&fx.host, State::Unreachable);
    let _ = p.write(b"one\n");
    let _ = p.write(b"two\n");
    fx.drop_link(false);
    wait_state(&fx.host, State::Connected);
    let got = l.wait(3);
    assert_eq!(got.join(","), "first,got one,got two");
    let _ = p.close_input();
    wait_closed(&p.done(), Duration::from_secs(10), "no exit");
    assert!(!p.lost(), "lost");
    assert!(p.err().is_none(), "err {:?}", p.err());
}

#[test]
fn test_output_printed_while_away_arrives_once_in_order() {
    let fx = HelperFixture::new();
    let l = Lines::default();
    let p = fx
        .host
        .start_proc(
            Spec {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    "for i in 1 2 3 4 5 6; do echo $i; sleep 0.2; done".into(),
                ],
                ..Default::default()
            },
            l.callback(),
        )
        .unwrap();
    l.wait(1);
    fx.drop_link(true);
    thread::sleep(Duration::from_millis(700));
    fx.drop_link(false);
    wait_closed(&p.done(), Duration::from_secs(15), "no exit");
    assert_eq!(l.wait(6).join(""), "123456");
}

#[test]
fn test_a_new_client_adopts_a_process_and_reads_its_whole_log() {
    let fx = HelperFixture::new();
    let l = Lines::default();
    let p = fx
        .host
        .start_proc(
            Spec {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    r#"read x; echo "a $x"; read y; echo "b $y""#.into(),
                ],
                key: "session-1".into(),
                ..Default::default()
            },
            l.callback(),
        )
        .unwrap();
    let _ = p.write(b"x\n");
    l.wait(1);
    let id = p.id().to_string();
    fx.drop_link(true);
    fx.host.detach();
    wait_state(&fx.host, State::Unreachable);
    fx.drop_link(false);
    wait_state(&fx.host, State::Connected);
    let ctx = Ctx::background();
    let procs = fx.host.procs(&ctx).unwrap();
    assert_eq!(procs.len(), 1, "procs {procs:?}");
    assert!(procs[0].key.starts_with("session-1-"));
    assert!(!procs[0].exited);

    let log = fx.host.log(&ctx, &id).unwrap();
    assert_eq!(log.len(), 2, "log {log:?}");
    assert!(log[0].input);
    assert_eq!(String::from_utf8_lossy(&log[1].data), "a x");

    let again = Lines::default();
    let (q, info) = fx
        .host
        .adopt(&ctx, &id, 0, None, again.callback())
        .unwrap();
    assert!(info.key.starts_with("session-1-"));
    let _ = q.write(b"y\n");
    assert_eq!(again.wait(2).join(","), "a x,b y");
    wait_closed(&q.done(), Duration::from_secs(10), "no exit");
}

#[test]
fn test_files_run_and_repo_operations_go_through_the_helper() {
    let fx = HelperFixture::new();
    let ctx = Ctx::background();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    sb_hosts::output(
        &ctx,
        &fx.host,
        Cmd {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "git init -q -b main && git config user.email t@t && git config user.name t && echo a > a.txt && git add . && git commit -qm init".into(),
            ],
            dir: dir.clone(),
            ..Default::default()
        },
    )
    .unwrap();

    let ops = fx.host.repo();
    let root = ops.root(&dir);
    let real = fs::canonicalize(&dir).unwrap();
    assert_eq!(root, real.to_string_lossy());

    let sha = ops.checkpoint(&dir, &checkpoint_ref("s", 0)).unwrap();
    assert!(!sha.is_empty());

    fs::write(tmp.path().join("a.txt"), b"b\n").unwrap();
    let patch = ops.changes(&dir, &[sha.clone()], 1 << 20).unwrap();
    assert!(
        String::from_utf8_lossy(&patch.text).contains("+b"),
        "patch {:?}",
        patch
    );

    let out = ops
        .git(
            &dir,
            &[],
            &["rev-parse".into(), "--abbrev-ref".into(), "HEAD".into()],
        )
        .unwrap();
    assert_eq!(out, "main");

    assert!(ops
        .git(&dir, &[], &["no-such-command".into()])
        .is_err());

    ops.restore(&dir, &sha).unwrap();
    assert_eq!(fs::read_to_string(tmp.path().join("a.txt")).unwrap(), "a\n");

    let missing_err = fx
        .host
        .read_file(&ctx, &tmp.path().join("missing").to_string_lossy(), 0)
        .unwrap_err();
    assert!(missing_err.is_not_exist(), "missing: {missing_err:?}");

    let l = fx.host.load(&ctx).unwrap();
    assert!(l.cores > 0, "load {l:?}");
}

#[test]
fn test_tool_calls_relay_to_this_mac_and_fail_soft_when_it_is_away() {
    let _guard = RELAY_HOLD_LOCK.lock();
    let old = RELAY_HOLD.get();
    RELAY_HOLD.set(Duration::from_secs(1));
    struct Restore(Duration);
    impl Drop for Restore {
        fn drop(&mut self) {
            RELAY_HOLD.set(self.0);
        }
    }
    let _r = Restore(old);

    // Note: this test runs against the spawned helper binary (whose RELAY_HOLD is 20s by default
    // if using localHelper) — wait: in Go `localHelper` spawns `bin` which has default RelayHold=20s,
    // wait: in Go `TestToolCallsRelayToThisMacAndFailSoftWhenItIsAway` sets `RelayHold = time.Second`,
    // which only affects in-process servers unless we either use in-process server OR wait up to 25s!
    // Wait: in Go's `TestToolCallsRelayToThisMacAndFailSoftWhenItIsAway`, Go's HTTP post waits 20s in
    // the spawned binary (since `RelayHold = time.Second` didn't cross the process boundary!).
    // Using an in-process server here makes it complete in ~1s while exercising the exact same protocol,
    // OR let's run an in-process Server over UnixSocket just like `TestASlowToolCallOnAConnectedMacGetsItsAnswer`!
    let dir = make_tmp_sbhd_dir();
    let srv = Server::new(&dir, "");
    let srv_run = srv.clone();
    thread::spawn(move || {
        let _ = srv_run.serve();
    });
    // Wait for socket.
    let sock = socket_path(&dir);
    for _ in 0..100 {
        if UnixStream::connect(&sock).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    let refuse = Arc::new(Mutex::new(false));
    let last: Arc<Mutex<Option<Arc<UnixTransport>>>> = Arc::new(Mutex::new(None));
    let sock_d = sock.clone();
    let refuse_d = refuse.clone();
    let last_d = last.clone();
    let dial = Arc::new(move |_ctx: &Ctx| -> sb_hosts::HostResult<Arc<dyn Transport>> {
        if *refuse_d.lock() {
            return Err(HostError::Other("refused".into()));
        }
        let s = UnixStream::connect(&sock_d).map_err(HostError::from)?;
        let t = Arc::new(UnixTransport::new(s));
        *last_d.lock() = Some(t.clone());
        Ok(t)
    });

    let h = Host::new("local", Arc::new(LocalHost::new()), "", Some(dial));
    h.begin();
    wait_state(&h, State::Connected);

    let ln = TcpListener::bind("127.0.0.1:0").unwrap();
    let local_port = ln.local_addr().unwrap().port();
    let stop_http = Arc::new(AtomicBool::new(false));
    let stop_c = stop_http.clone();
    thread::spawn(move || {
        for s in ln.incoming().flatten() {
            if stop_c.load(Ordering::Relaxed) {
                break;
            }
            if let Ok(req) = read_http_request(&s, MAX_RELAY_BODY) {
                let body = format!(
                    r#"{{"path":"{}","body":{}}}"#,
                    req.path,
                    String::from_utf8_lossy(&req.body)
                );
                let _ = write_http_response(
                    &s,
                    &HttpRes {
                        status: 200,
                        content_type: "application/json".into(),
                        body: body.into_bytes(),
                    },
                );
            }
        }
    });

    let port = h.relay(&Ctx::background(), local_port).unwrap();
    let resp = post_json(port, "/mcp/tok", r#"{"id":7}"#);
    assert_eq!(
        String::from_utf8_lossy(&resp.body),
        r#"{"path":"/mcp/tok","body":{"id":7}}"#
    );

    *refuse.lock() = true;
    if let Some(t) = last.lock().clone() {
        t.close();
    }
    wait_state(&h, State::Unreachable);

    let resp = post_json(port, "/mcp/tok", r#"{"jsonrpc":"2.0","id":8}"#);
    let body = String::from_utf8_lossy(&resp.body);
    assert!(
        body.contains(r#""isError":true"#) && body.contains(r#""id":8"#),
        "away answer {body}"
    );

    stop_http.store(true, Ordering::Relaxed);
    let _ = std::net::TcpStream::connect(("127.0.0.1", local_port));
    h.close();
    srv.stop();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_a_refresh_reconnects_and_the_process_carries_on() {
    let fx = HelperFixture::new();
    let l = Lines::default();
    let p = fx
        .host
        .start_proc(
            Spec {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    r#"while read x; do echo "got $x"; done"#.into(),
                ],
                ..Default::default()
            },
            l.callback(),
        )
        .unwrap();
    fx.host.refresh();
    wait_state(&fx.host, State::Connected);
    let _ = p.write(b"after\n");
    let got = l.wait(1);
    assert_eq!(got[0], "got after");
    let _ = p.close_input();
    wait_closed(&p.done(), Duration::from_secs(10), "no exit");
}

#[test]
fn test_a_hosts_quiet_limit_ends_an_agent_that_prints_nothing_while_no_client_is_there() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let s = Server::new(tmp.path(), "test");
    let sp = s
        .start_proc(Spec {
            argv: vec!["sleep".into(), "60".into()],
            ..Default::default()
        })
        .unwrap();
    let p = s.proc(&sp.proc).unwrap();
    let proc_handle = p.mu.lock().proc.clone().unwrap();
    let discard = SConn::new(1, Arc::new(DiscardTransport), None);
    s.handle(
        &discard,
        Msg {
            op: "config".into(),
            args: Some(gojson::raw_from_bytes(br#"{"idleKill":50000000}"#.to_vec())),
            ..Default::default()
        },
    );
    thread::sleep(Duration::from_millis(100));
    {
        s.mu.lock().last_seen = Instant::now() - Duration::from_secs(1);
    }
    assert!(
        !s.reap_once(),
        "the daemon wants to exit with an agent running"
    );
    wait_closed(
        &proc_handle.done(),
        Duration::from_secs(5),
        "the quiet agent was not ended",
    );
    s.forget(&sp.proc);
}

#[test]
fn test_a_line_handler_may_wait_for_start_to_return() {
    let fx = HelperFixture::new();
    let (started_tx, started_rx) = bounded::<()>(0);
    let (got_tx, got_rx) = bounded::<String>(4);
    let p = fx
        .host
        .start_proc(
            Spec {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    r#"echo hello; read x; echo "got $x""#.into(),
                ],
                ..Default::default()
            },
            Box::new(move |b: &[u8]| {
                if matches!(
                    started_rx.recv_timeout(Duration::from_secs(5)),
                    Err(RecvTimeoutError::Timeout)
                ) {
                    let _ = got_tx.try_send("timed out".into());
                    return;
                }
                let _ = got_tx.try_send(String::from_utf8_lossy(b).into_owned());
            }),
        )
        .unwrap();
    drop(started_tx);
    let first = got_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(first, "hello");
    let _ = p.write(b"x\n");
    let second = got_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(second, "got x");
    wait_closed(&p.done(), Duration::from_secs(10), "no exit");
}

#[test]
fn test_an_adopted_process_is_handed_over_before_its_lines_arrive() {
    let fx = HelperFixture::new();
    let p = fx
        .host
        .start_proc(
            Spec {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    r#"echo one; read x; echo "got $x""#.into(),
                ],
                ..Default::default()
            },
            Box::new(|_| {}),
        )
        .unwrap();
    thread::sleep(Duration::from_millis(200));
    let id = p.id().to_string();
    fx.drop_link(true);
    fx.host.detach();
    wait_state(&fx.host, State::Unreachable);
    fx.drop_link(false);
    wait_state(&fx.host, State::Connected);

    let (got_tx, got_rx) = bounded::<String>(4);
    let mine: Arc<Mutex<Option<Arc<CProc>>>> = Arc::new(Mutex::new(None));
    let mine_set = mine.clone();
    let mine_cb = mine.clone();
    let _ = fx
        .host
        .adopt(
            &Ctx::background(),
            &id,
            0,
            Some(Box::new(move |q| {
                *mine_set.lock() = Some(q);
            })),
            Box::new(move |b: &[u8]| {
                let s = String::from_utf8_lossy(b).into_owned();
                if s == "one" {
                    let q = mine_cb.lock().clone().expect("onProc must run before lines");
                    let _ = q.write(b"x\n");
                }
                let _ = got_tx.try_send(s);
            }),
        )
        .unwrap();
    for want in ["one", "got x"] {
        let g = got_rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("no {want:?}"));
        assert_eq!(g, want);
    }
}

#[test]
fn test_a_relayed_call_can_only_reach_the_tool_server() {
    for path in [
        "@example.com/x",
        "//example.com/x",
        "/other",
        "",
        "http://example.com/mcp/x",
    ] {
        assert!(
            crate::http_relay::relay_url(1234, path).is_err(),
            "{path:?} should be refused"
        );
    }
    let u = crate::http_relay::relay_url(1234, "/mcp/abc?x=1").unwrap();
    assert_eq!(u, "http://127.0.0.1:1234/mcp/abc?x=1");
}

#[test]
fn test_a_write_lost_on_a_dying_link_is_sent_again_after_the_reconnect() {
    let fx = HelperFixture::new();
    let l = Lines::default();
    let p = fx
        .host
        .start_proc(
            Spec {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    r#"while read x; do echo "got $x"; done"#.into(),
                ],
                ..Default::default()
            },
            l.callback(),
        )
        .unwrap();
    let _ = p.write(b"one\n");
    l.wait(1);
    fx.blackhole.store(true, Ordering::SeqCst);
    let _ = p.write(b"two\n");
    thread::sleep(Duration::from_millis(200));
    fx.drop_link(true);
    fx.blackhole.store(false, Ordering::SeqCst);
    wait_state(&fx.host, State::Unreachable);
    fx.drop_link(false);
    wait_state(&fx.host, State::Connected);
    assert_eq!(l.wait(2).join(","), "got one,got two");
    let _ = p.write(b"three\n");
    assert_eq!(l.wait(3).join(","), "got one,got two,got three");
    let _ = p.close_input();
    wait_closed(&p.done(), Duration::from_secs(10), "no exit");
}

#[test]
fn test_a_link_that_stops_answering_is_noticed_by_the_heartbeat() {
    let fx = {
        let _guard = HEARTBEAT_LOCK.lock();
        let old = HEARTBEAT_EVERY.get();
        HEARTBEAT_EVERY.set(Duration::from_millis(200));
        let fx = HelperFixture::new();
        HEARTBEAT_EVERY.set(old);
        fx
    };
    let states: Arc<Mutex<Vec<State>>> = Arc::new(Mutex::new(Vec::new()));
    let states_c = states.clone();
    fx.host.on_state(Box::new(move |st| {
        states_c.lock().push(st);
    }));
    fx.blackhole.store(true, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(1500));
    fx.blackhole.store(false, Ordering::SeqCst);
    wait_state(&fx.host, State::Connected);
    let got = states.lock().clone();
    assert!(
        got.contains(&State::Unreachable),
        "states {got:?}: the silent link was never dropped"
    );
}

struct BrokenAfter {
    n: Mutex<usize>,
    closed_rx: Receiver<()>,
}

impl Transport for BrokenAfter {
    fn read(&self, _buf: &mut [u8]) -> io::Result<usize> {
        let _ = self.closed_rx.recv();
        Ok(0)
    }
    fn write_all(&self, _buf: &[u8]) -> io::Result<()> {
        let mut g = self.n.lock();
        if *g == 0 {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"));
        }
        *g -= 1;
        Ok(())
    }
    fn close(&self) {}
}

#[test]
fn test_writes_queued_while_away_are_kept_when_the_link_breaks_during_the_resend() {
    let (closed_tx, closed_rx) = bounded(0);
    let link = Arc::new(BrokenAfter {
        n: Mutex::new(1),
        closed_rx,
    });
    let c = Client::new(link, Arc::new(|_| {}));
    let p = CProc::new(None, "p1".into(), 0, 0, Box::new(|_| {}));
    {
        let mut st = p.mu.lock();
        for w in ["W1", "W2", "W3"] {
            st.queue.push(Msg {
                op: "write".into(),
                proc: "p1".into(),
                data: w.as_bytes().to_vec(),
                ..Default::default()
            });
        }
    }
    p.resume(&c, &ProcInfo::default());
    let left: Vec<String> = {
        let st = p.mu.lock();
        st.sent
            .iter()
            .chain(st.queue.iter())
            .map(|m| String::from_utf8_lossy(&m.data).into_owned())
            .collect()
    };
    drop(closed_tx);
    assert_eq!(left.join(","), "W1,W2,W3");
}

struct SlowReader {
    inner: Arc<MemPipeEnd>,
    delay: Duration,
    chunk: usize,
}

impl Transport for SlowReader {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        thread::sleep(self.delay);
        let n = buf.len().min(self.chunk);
        self.inner.read(&mut buf[..n])
    }
    fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        self.inner.write_all(buf)
    }
    fn close(&self) {
        self.inner.close();
    }
}

#[test]
fn test_a_small_reply_is_not_held_behind_a_large_one() {
    let (a, b) = mem_pipe();
    let sc = SConn::new(1, a.clone(), None);
    let slow_b = Arc::new(SlowReader {
        inner: b.clone(),
        delay: Duration::from_millis(20),
        chunk: 64 << 10,
    });
    let c = Client::new(slow_b, Arc::new(|_| {}));
    let (big_tx, big_rx) = bounded(1);
    let (small_tx, small_rx) = bounded(1);
    {
        let mut st = c.mu.lock();
        st.wait.insert(1, big_tx);
        st.wait.insert(2, small_tx);
    }
    let payload = format!("\"{}\"", "x".repeat(4 << 20));
    let sc1 = sc.clone();
    let payload_send = payload.clone();
    thread::spawn(move || {
        let _ = sc1.send(&Msg {
            id: 1,
            res: Some(gojson::raw_from_bytes(payload_send.into_bytes())),
            ..Default::default()
        });
    });
    thread::sleep(Duration::from_millis(100));
    let sc2 = sc.clone();
    thread::spawn(move || {
        let _ = sc2.send(&Msg {
            id: 2,
            res: Some(gojson::raw_from_bytes(br#""pong""#.to_vec())),
            ..Default::default()
        });
    });

    let timeout1 = crossbeam_channel::after(Duration::from_secs(10));
    crossbeam_channel::select! {
        recv(small_rx) -> _ => {}
        recv(big_rx) -> m => panic!("the large reply ({} bytes) came first", m.unwrap().res_str().unwrap_or("").len()),
        recv(timeout1) -> _ => panic!("the small reply waited for the large one"),
    }

    let big_msg = big_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the large reply never arrived");
    assert_eq!(big_msg.res_str().unwrap_or(""), payload);
    a.close();
    b.close();
}

#[test]
fn test_a_slow_tool_call_on_a_connected_mac_gets_its_answer() {
    let _guard = RELAY_HOLD_LOCK.lock();
    let old = RELAY_HOLD.get();
    RELAY_HOLD.set(Duration::from_millis(500));
    struct Restore(Duration);
    impl Drop for Restore {
        fn drop(&mut self) {
            RELAY_HOLD.set(self.0);
        }
    }
    let _r = Restore(old);

    let dir = make_tmp_sbhd_dir();
    let srv = Server::new(&dir, "");
    let srv_run = srv.clone();
    thread::spawn(move || {
        let _ = srv_run.serve();
    });
    let sock = socket_path(&dir);
    for _ in 0..100 {
        if UnixStream::connect(&sock).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    let sock_d = sock.clone();
    let h = Host::new(
        "inproc",
        Arc::new(LocalHost::new()),
        "",
        Some(Arc::new(move |_| {
            let s = UnixStream::connect(&sock_d).map_err(HostError::from)?;
            Ok(Arc::new(UnixTransport::new(s)) as Arc<dyn Transport>)
        })),
    );
    h.begin();
    wait_state(&h, State::Connected);

    let ln = TcpListener::bind("127.0.0.1:0").unwrap();
    let local_port = ln.local_addr().unwrap().port();
    thread::spawn(move || {
        if let Ok((s, _)) = ln.accept() {
            let _ = read_http_request(&s, MAX_RELAY_BODY);
            thread::sleep(Duration::from_secs(3));
            let _ = write_http_response(
                &s,
                &HttpRes {
                    status: 200,
                    content_type: "application/json".into(),
                    body: br#"{"jsonrpc":"2.0","id":9,"result":"done"}"#.to_vec(),
                },
            );
        }
    });

    let port = h.relay(&Ctx::background(), local_port).unwrap();
    let resp = post_json(port, "/mcp/tok", r#"{"jsonrpc":"2.0","id":9}"#);
    let body = String::from_utf8_lossy(&resp.body);
    assert!(
        body.contains(r#""result":"done""#),
        "a slow answer from a connected Mac became {body}"
    );
    h.close();
    srv.stop();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_a_start_whose_answer_was_lost_ends_the_process_it_made() {
    let fx = HelperFixture::new();
    let ctx = Ctx::background();
    let args = gojson::marshal_raw(&StartArgs {
        spec: crate::proto::WireSpec {
            key: "lost-1".into(),
            argv: vec!["sleep".into(), "60".into()],
            ..Default::default()
        },
    });
    let _res: StartRes = fx
        .host
        .call(
            &ctx,
            Msg {
                op: "start".into(),
                args: Some(args),
                ..Default::default()
            },
        )
        .unwrap();
    fx.host.end_stray("lost-1");
    let procs = fx.host.procs(&ctx).unwrap();
    assert!(
        !procs.iter().any(|p| p.key == "lost-1" && !p.exited),
        "the process of a lost start still runs"
    );
}

#[test]
fn test_every_start_has_its_own_key() {
    let fx = HelperFixture::new();
    let mut started = Vec::new();
    for _ in 0..2 {
        let p = fx
            .host
            .start_proc(
                Spec {
                    key: "session-1".into(),
                    argv: vec!["sleep".into(), "30".into()],
                    ..Default::default()
                },
                Box::new(|_| {}),
            )
            .unwrap();
        started.push(p);
    }
    let procs = fx.host.procs(&Ctx::background()).unwrap();
    let mut seen = HashSet::new();
    for p in &procs {
        assert!(
            seen.insert(p.key.clone()),
            "two processes share the key {:?}, so ending a lost start could end the other",
            p.key
        );
    }
    for p in started {
        p.kill();
    }
}

struct SlowWriteUnix {
    inner: UnixTransport,
    bps: usize,
}

impl Transport for SlowWriteUnix {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
    fn write_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let k = buf.len().min(4096);
            self.inner.write_all(&buf[..k])?;
            buf = &buf[k..];
            let secs = (k as f64) / (self.bps as f64);
            thread::sleep(Duration::from_secs_f64(secs));
        }
        Ok(())
    }
    fn flush(&self) -> io::Result<()> {
        self.inner.flush()
    }
    fn close(&self) {
        self.inner.close();
    }
}

#[test]
fn test_a_large_upload_on_a_slow_link_keeps_the_link() {
    let dir = make_tmp_sbhd_dir();
    let srv = Server::new(&dir, "");
    let srv_run = srv.clone();
    thread::spawn(move || {
        let _ = srv_run.serve();
    });
    let sock = socket_path(&dir);
    for _ in 0..100 {
        if UnixStream::connect(&sock).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    let h = {
        let _guard = HEARTBEAT_LOCK.lock();
        let old = HEARTBEAT_EVERY.get();
        HEARTBEAT_EVERY.set(Duration::from_secs(1));
        let sock_d = sock.clone();
        let h = Host::new(
            "zz",
            Arc::new(LocalHost::new()),
            "",
            Some(Arc::new(move |_| {
                let s = UnixStream::connect(&sock_d).map_err(HostError::from)?;
                Ok(Arc::new(SlowWriteUnix {
                    inner: UnixTransport::new(s),
                    bps: 1 << 20,
                }) as Arc<dyn Transport>)
            })),
        );
        HEARTBEAT_EVERY.set(old);
        h
    };
    h.begin();
    wait_state(&h, State::Connected);
    let f = dir.join("up");
    let data = vec![0u8; 2400 << 10];
    h.append(&Ctx::background(), &f.to_string_lossy(), &data)
        .unwrap_or_else(|e| {
            panic!(
                "a large upload on a slow link: {e}, state now {}",
                h.state()
            )
        });
    assert_eq!(fs::read(&f).unwrap().len(), 2400 << 10);
    h.close();
    srv.stop();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_a_reconnect_never_holds_the_host_while_waiting_on_a_process() {
    let fx = HelperFixture::new();
    let p = fx
        .host
        .start_proc(
            Spec {
                argv: vec!["sh".into(), "-c".into(), "while read x; do :; done".into()],
                ..Default::default()
            },
            Box::new(|_| {}),
        )
        .unwrap();
    let lock = p.mu.lock();
    fx.host.refresh();
    let dl = Instant::now() + Duration::from_secs(5);
    while fx.host.state() == State::Connected && Instant::now() < dl {
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_secs(1));
    let (tx, rx) = bounded(1);
    let h_c = fx.host.clone();
    thread::spawn(move || {
        let _ = h_c.client();
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(5))
        .expect("the reconnect holds the host while it waits on a process's lock");
    drop(lock);
    wait_state(&fx.host, State::Connected);
}

struct SilentLink {
    closed_tx: Mutex<Option<crossbeam_channel::Sender<()>>>,
    closed_rx: Receiver<()>,
}

impl SilentLink {
    fn new() -> Arc<Self> {
        let (tx, rx) = bounded(0);
        Arc::new(Self {
            closed_tx: Mutex::new(Some(tx)),
            closed_rx: rx,
        })
    }
}

impl Transport for SilentLink {
    fn read(&self, _buf: &mut [u8]) -> io::Result<usize> {
        let _ = self.closed_rx.recv();
        Ok(0)
    }
    fn write_all(&self, _buf: &[u8]) -> io::Result<()> {
        Ok(())
    }
    fn close(&self) {
        let _ = self.closed_tx.lock().take();
    }
}

#[test]
fn test_a_reattach_that_fails_closes_the_connection_to_try_again() {
    let link = SilentLink::new();
    let c = Client::new(link.clone(), Arc::new(|_| {}));
    let h = Host::new("half", Arc::new(LocalHost::new()), "", None);
    let p = CProc::new(Some(h), "p1".into(), 0, 0, Box::new(|_| {}));
    let ctx = Ctx::background().with_timeout(Duration::from_millis(200));
    assert!(
        p.reattach(&ctx, &c).is_err(),
        "an attach with no answer reported success"
    );
    wait_closed(
        &link.closed_rx,
        Duration::from_secs(2),
        "the connection stayed open with the process half attached",
    );
}

#[test]
fn test_a_process_the_daemon_cannot_reattach_is_lost_not_retried_forever() {
    let (a, b) = mem_pipe();
    let c = Client::new(a.clone(), Arc::new(|_| {}));
    let b_srv = b.clone();
    thread::spawn(move || {
        let mut rd = WireLineReader::new(TransportReader(b_srv.clone()));
        while let Some(line) = rd.next_line() {
            if let Some(m) = Msg::decode(&line) {
                let mut out = Msg {
                    id: m.id,
                    err: "open log: permission denied".into(),
                    ..Default::default()
                }
                .encode();
                out.push(b'\n');
                let _ = b_srv.write_all(&out);
            }
        }
    });
    let h = Host::new("half", Arc::new(LocalHost::new()), "", None);
    let p = CProc::new(Some(h), "p1".into(), 0, 0, Box::new(|_| {}));
    p.reattach(&Ctx::background(), &c)
        .expect("a daemon error dropped the connection");
    assert!(
        matches!(
            p.done.try_recv(),
            Err(crossbeam_channel::TryRecvError::Disconnected)
        ),
        "the process was left half attached"
    );
    assert!(p.lost());
    a.close();
    b.close();
}

#[test]
fn test_a_large_output_line_on_a_slow_link_arrives() {
    let (a, b) = mem_pipe();
    let sc = SConn::new(1, a.clone(), Some(Duration::from_secs(3)));
    let (got_tx, got_rx) = bounded::<Msg>(1);
    let crawl = Arc::new(SlowReader {
        inner: b.clone(),
        delay: Duration::from_millis(100),
        chunk: 16 << 10,
    });
    let _c = Client::new(
        crawl,
        Arc::new(move |m| {
            let _ = got_tx.try_send(m);
        }),
    );
    let line = vec![b'x'; 1 << 20];
    sc.send(&Msg {
        ev: "line".into(),
        proc: "p1".into(),
        seq: 7,
        data: line.clone(),
        ..Default::default()
    })
    .expect("the line could not be sent");
    let m = got_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the line never arrived");
    assert_eq!(m.ev, "line");
    assert_eq!(m.seq, 7);
    assert_eq!(m.data, line);
    a.close();
    b.close();
}

// ===========================================================================
// Port of server_test.go (all 15 tests)
// ===========================================================================

#[test]
fn test_a_connection_that_cannot_take_a_write_is_closed() {
    let _guard = WRITE_TIMEOUT_LOCK.lock();
    let old = WRITE_TIMEOUT.get();
    WRITE_TIMEOUT.set(Duration::from_millis(100));
    struct Restore(Duration);
    impl Drop for Restore {
        fn drop(&mut self) {
            WRITE_TIMEOUT.set(self.0);
        }
    }
    let _r = Restore(old);

    let (a, b) = mem_pipe();
    let c = SConn::new(1, a, None);
    assert!(
        c.send(&Msg {
            ev: "line".into(),
            data: b"x".to_vec(),
            ..Default::default()
        })
        .is_err(),
        "a write nobody read succeeded"
    );
    let (done_tx, done_rx) = bounded(1);
    thread::spawn(move || {
        let mut buf = [0u8; 64];
        loop {
            match b.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("the connection was left open after a failed write");
}

#[test]
fn test_input_written_after_the_log_is_cut_is_not_missing_output() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let s = Server::new(tmp.path(), "test");
    let res = s
        .start_proc(Spec {
            argv: vec!["sh".into(), "-c".into(), "echo one; cat > /dev/null".into()],
            ..Default::default()
        })
        .unwrap();
    let p = s.proc(&res.proc).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while p.mu.lock().seq < 1 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    p.mu.lock().cut = true;
    s.proc_io(&Msg {
        op: "write".into(),
        proc: res.proc.clone(),
        data: b"hi\n".to_vec(),
        ..Default::default()
    })
    .unwrap();
    let discard = SConn::new(1, Arc::new(DiscardTransport), None);
    let info = s.attach(&discard, &res.proc, 1).unwrap();
    assert!(!info.cut, "attach after the last output: cut={}", info.cut);
    s.forget(&res.proc);
}

#[test]
fn test_a_daemon_starts_with_no_logs_left_from_before() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let stale = tmp.path().join("logs").join("old.log");
    fs::write(&stale, b"x").unwrap();
    let s = Server::new(tmp.path(), "test");
    s.clear_logs().unwrap();
    assert!(
        !stale.exists(),
        "a log from an earlier daemon is still there"
    );
}

#[test]
fn test_two_daemons_starting_together_leave_one_running() {
    for i in 0..20 {
        let dir = make_tmp_sbhd_dir();
        let (err_tx, err_rx) = bounded::<io::Result<()>>(2);
        let (start_tx, start_rx) = bounded::<()>(0);
        let mut servers = Vec::new();
        for _ in 0..2 {
            let srv = Server::new(&dir, "b");
            servers.push(srv.clone());
            let rx = start_rx.clone();
            let tx = err_tx.clone();
            thread::spawn(move || {
                let _ = rx.recv();
                let _ = tx.send(srv.serve());
            });
        }
        drop(start_tx);

        let _ = err_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("try {i}: both daemons are running"));
        if let Ok(second) = err_rx.recv_timeout(Duration::from_millis(200)) {
            panic!("try {i}: no daemon is running: {second:?}");
        }
        let c = UnixStream::connect(socket_path(&dir))
            .unwrap_or_else(|e| panic!("try {i}: the running daemon is not on the socket: {e}"));
        drop(c);

        for srv in servers {
            srv.stop();
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn test_repo_calls_use_the_login_path_the_client_sends() {
    use std::os::unix::fs::PermissionsExt;
    let bin = tempfile::tempdir().unwrap();
    let fake_git = bin.path().join("git");
    fs::write(&fake_git, b"#!/bin/sh\necho login-git\n").unwrap();
    fs::set_permissions(&fake_git, fs::Permissions::from_mode(0o755)).unwrap();

    let s = Server::new(tempfile::tempdir().unwrap().path(), "b");
    let discard = SConn::new(1, Arc::new(DiscardTransport), None);
    let cfg = format!(r#"{{"path":"{}:/usr/bin:/bin"}}"#, bin.path().display());
    s.handle(
        &discard,
        Msg {
            op: "config".into(),
            args: Some(gojson::raw_from_bytes(cfg.into_bytes())),
            ..Default::default()
        },
    );
    let raw_args = format!(r#"["{}",null,"version"]"#, bin.path().display());
    let res = s.repo_call("Git", &raw_args).unwrap();
    let out: Vec<String> = serde_json::from_str(res.get()).unwrap();
    assert_eq!(out, vec!["login-git".to_string()]);
}

#[test]
fn test_a_daemon_keeps_an_exit_no_client_has_seen() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let s = Server::new(tmp.path(), "test");
    let res = s
        .start_proc(Spec {
            argv: vec!["sh".into(), "-c".into(), "echo last words".into()],
            ..Default::default()
        })
        .unwrap();
    let p = s.proc(&res.proc).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !p.mu.lock().exited && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    s.mu.lock().last_seen = Instant::now() - Duration::from_secs(3600);
    assert!(
        !s.reap_once(),
        "the daemon would exit and delete the log of an exit no client has seen"
    );
    s.forget(&res.proc);
    assert!(s.reap_once(), "the daemon stays with nothing left");
}

#[test]
fn test_agents_get_the_login_environment_the_client_sends() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let s = Server::new(tmp.path(), "test");
    let discard = SConn::new(1, Arc::new(DiscardTransport), None);
    s.handle(
        &discard,
        Msg {
            op: "config".into(),
            args: Some(gojson::raw_from_bytes(
                br#"{"env":["FOO=from login","BAR=from login"]}"#.to_vec(),
            )),
            ..Default::default()
        },
    );
    let res = s
        .start_proc(Spec {
            env: vec!["BAR=from account".into()],
            argv: vec![
                "sh".into(),
                "-c".into(),
                r#"printf '%s|%s' "$FOO" "$BAR""#.into(),
            ],
            ..Default::default()
        })
        .unwrap();
    let p = s.proc(&res.proc).unwrap();
    let proc_handle = p.mu.lock().proc.clone().unwrap();
    wait_closed(&proc_handle.done(), Duration::from_secs(5), "no exit");
    let log = s.read_log(&res.proc).unwrap();
    assert!(!log.is_empty(), "log empty");
    assert_eq!(
        String::from_utf8_lossy(&log.last().unwrap().data),
        "from login|from account"
    );
    s.forget(&res.proc);
}

#[test]
fn test_an_agent_that_stops_reading_does_not_hold_the_connection() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let s = Server::new(tmp.path(), "test");
    let stuck = s
        .start_proc(Spec {
            argv: vec!["sleep".into(), "30".into()],
            ..Default::default()
        })
        .unwrap();
    let mut big = vec![b'x'; 1 << 20];
    big.push(b'\n');
    let (done_tx, done_rx) = bounded(1);
    let s_c = s.clone();
    let proc_id = stuck.proc.clone();
    thread::spawn(move || {
        let r = s_c.proc_io(&Msg {
            op: "write".into(),
            proc: proc_id,
            seq: 1,
            data: big,
            ..Default::default()
        });
        let _ = done_tx.send(r);
    });
    done_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("a write to an agent that reads nothing held the connection's reader")
        .unwrap();
    s.forget(&stuck.proc);
}

#[test]
fn test_a_reconnect_after_the_log_cap_gets_the_lines_since_the_cut() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let s = Server::new(tmp.path(), "test");
    let res = s
        .start_proc(Spec {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "echo one; read x; echo two; echo three; cat > /dev/null".into(),
            ],
            ..Default::default()
        })
        .unwrap();
    let p = s.proc(&res.proc).unwrap();
    let wait_seq = |n: u64| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let got = p.mu.lock().out_seq;
            if got >= n {
                return;
            }
            assert!(Instant::now() < deadline, "output {got}, want {n}");
            thread::sleep(Duration::from_millis(10));
        }
    };
    wait_seq(1);
    p.mu.lock().cut = true;
    s.proc_io(&Msg {
        op: "write".into(),
        proc: res.proc.clone(),
        seq: 1,
        data: b"go\n".to_vec(),
        ..Default::default()
    })
    .unwrap();
    wait_seq(4);
    let (a, b) = mem_pipe();
    let (got_tx, got_rx) = bounded::<Vec<String>>(1);
    let b_rd = b.clone();
    thread::spawn(move || {
        let mut lines = Vec::new();
        let mut rd = WireLineReader::new(TransportReader(b_rd));
        while let Some(line) = rd.next_line() {
            if let Some(m) = Msg::decode(&line) {
                lines.push(String::from_utf8_lossy(&m.data).into_owned());
                if lines.len() == 2 {
                    break;
                }
            }
        }
        let _ = got_tx.send(lines);
    });
    let sc = SConn::new(1, a.clone(), None);
    let info = s.attach(&sc, &res.proc, 1).unwrap();
    assert!(!info.cut, "attach after the cap: cut={}", info.cut);
    let lines = got_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(lines.join(","), "two,three");
    a.close();
    b.close();
    s.forget(&res.proc);
}

#[test]
fn test_logged_input_leaves_out_long_values() {
    let img = "A".repeat(200 << 10);
    let input = format!(
        r#"{{"type":"user","message":{{"content":[{{"type":"text","text":"look"}},{{"type":"image","source":{{"type":"base64","data":"{img}"}}}}]}}}}"#
    );
    let out = slim_input(input.as_bytes());
    assert!(
        out.len() <= (1 << 10),
        "logged input {} bytes",
        out.len()
    );
    assert!(
        String::from_utf8_lossy(&out).contains(r#""look""#),
        "missing text"
    );
}

#[test]
fn test_a_daemon_in_a_long_folder_still_listens() {
    let _guard = ENV_LOCK.lock();
    let base = make_tmp_sbhd_dir();
    let old_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &base);

    let dir = base
        .join("a-very-long-user-name".repeat(3))
        .join("Library")
        .join("Application Support")
        .join("switchboard")
        .join("hostd")
        .join("0123456789abcdef");
    let sock = socket_path(&dir);
    assert!(
        sock.to_string_lossy().len() < 104,
        "socket path of {} bytes: {}",
        sock.to_string_lossy().len(),
        sock.display()
    );

    let srv = Server::new(&dir, "");
    let srv_run = srv.clone();
    thread::spawn(move || {
        let _ = srv_run.serve();
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut connected = false;
    while Instant::now() < deadline {
        if UnixStream::connect(&sock).is_ok() {
            connected = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    srv.stop();
    match old_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    let _ = fs::remove_dir_all(&base);
    assert!(connected, "no daemon on {}", sock.display());
}

#[test]
fn test_a_tool_call_goes_to_the_switchboard_that_owns_its_session() {
    let tmp = tempfile::tempdir().unwrap();
    let s = Server::new(tmp.path(), "test");
    let mine = SConn::new(1, Arc::new(DiscardTransport), None);
    let other = SConn::new(2, Arc::new(DiscardTransport), None);
    mine.relay.store(true, Ordering::SeqCst);
    other.relay.store(true, Ordering::SeqCst);
    {
        let mut st = s.mu.lock();
        st.conns.insert(1, mine.clone());
        st.conns.insert(2, other.clone());
        st.relay_to = Some(2);
    }
    let p = SProc::new(
        "p1".into(),
        String::new(),
        "tokmine".into(),
        None,
        PathBuf::new(),
    );
    p.mu.lock().conn = Some(mine.clone());
    s.mu.lock().procs.insert("p1".into(), p.clone());

    let got = s.relay_conn_for("/mcp/tokmine");
    assert_eq!(
        got.map(|c| c.id),
        Some(1),
        "a tool call went to the Switchboard that asked for the relay last, not the one that owns the session"
    );

    p.mu.lock().conn = None;
    let got2 = s.relay_conn_for("/mcp/tokmine");
    assert!(
        got2.is_none(),
        "a tool call of a session whose Switchboard is away went to another one"
    );
}

#[test]
fn test_a_socket_path_too_long_for_its_folder_stays_in_the_users_home() {
    let _guard = ENV_LOCK.lock();
    let home = make_tmp_sbhd_dir();
    let old_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home);

    let dir = home.join("x".repeat(120));
    let p = socket_path(&dir);
    let ps = p.to_string_lossy().into_owned();
    let hs = format!("{}/", home.display());
    let dir_res = socket_dir(&p);

    match old_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    let _ = fs::remove_dir_all(&home);

    assert!(
        ps.starts_with(&hs) && ps.len() < 104,
        "socket path {ps}"
    );
    dir_res.unwrap();
}

#[test]
fn test_a_long_replay_of_one_process_does_not_hold_the_daemon() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let s = Server::new(tmp.path(), "test");
    let res = s
        .start_proc(Spec {
            argv: vec!["sh".into(), "-c".into(), "cat > /dev/null".into()],
            ..Default::default()
        })
        .unwrap();
    let p = s.proc(&res.proc).unwrap();
    let lock = p.mu.lock();

    let s1 = s.clone();
    thread::spawn(move || {
        let _ = s1.reap_once();
    });
    let s2 = s.clone();
    thread::spawn(move || {
        let _ = s2.list();
    });
    thread::sleep(Duration::from_millis(200));

    let (got_tx, got_rx) = bounded(1);
    let s3 = s.clone();
    let id = res.proc.clone();
    thread::spawn(move || {
        let _ = s3.proc(&id);
        let _ = got_tx.send(());
    });
    got_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("the daemon waits on one process's replay");
    drop(lock);
    s.forget(&res.proc);
}

#[test]
fn test_a_process_forgotten_while_it_starts_is_ended() {
    let _guard = BEFORE_START_LOCK.lock();
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("logs")).unwrap();
    let s = Server::new(tmp.path(), "test");
    let marker_dir = tempfile::tempdir().unwrap();
    let marker = marker_dir.path().join("ran");
    let marker_s = marker.to_string_lossy().into_owned();

    let s_hook = s.clone();
    set_before_start(Some(Box::new(move |id| {
        s_hook.forget(id);
    })));
    struct ClearHook(String);
    impl Drop for ClearHook {
        fn drop(&mut self) {
            set_before_start(None);
            let _ = Command::new("pkill").args(["-f", &self.0]).status();
        }
    }
    let _clear = ClearHook(marker_s.clone());

    let res = s.start_proc(Spec {
        argv: vec![
            "sh".into(),
            "-c".into(),
            r#"touch "$0"; while :; do sleep 1; done"#.into(),
            marker_s.clone(),
        ],
        ..Default::default()
    });
    assert!(
        res.is_err(),
        "a start whose entry was forgotten reported success"
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let out = Command::new("pgrep")
            .args(["-f", &marker_s])
            .output()
            .unwrap();
        if out.stdout.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the process still runs with nothing tracking it: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        thread::sleep(Duration::from_millis(50));
    }
}
