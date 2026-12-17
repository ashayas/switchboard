//! Remote helper daemon server, ported from `hostd/server.go`.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{bounded, select, Receiver, Sender};
use parking_lot::{Condvar, Mutex};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use sb_hosts::{Cmd, CmdResult, Ctx, FileInfo, Host, HostError, HostResult, Info, Load, Proc, Spec, State, Usage};

use crate::gojson::{self, GoTime};
use crate::http_relay::{
    read_http_request, relay_unavailable_response, write_http_response, MAX_RELAY_BODY,
};
use crate::local::{create_temp_in, LocalHost};
use crate::proto::{
    self, err_kind, err_text, frames, slim_input, Config, ExitInfo, FileArgs, Hello, HttpRes,
    Knob, LogLine, Msg, ProcInfo, StartArgs, StartRes, WireCmd, WireFileInfo, WireInfo,
    WireResult, VERSION,
};
use crate::repo::{dispatch_repo, DirectRepo};
use crate::sys;
use crate::transport::{Transport, TransportReader, WireLineReader};

/// Maximum per-process log file size before switching to the in-memory tail ring buffer.
pub const LOG_CAP: i64 = 64 << 20;
/// Maximum in-memory tail ring buffer size after the log is cut.
pub const TAIL_CAP: usize = 16 << 20;

pub static IDLE_KILL: Knob = Knob::new(Duration::from_secs(24 * 3600));
pub static IDLE_EXIT: Knob = Knob::new(Duration::from_secs(10 * 60));
pub static KEEP_EXITED: Knob = Knob::new(Duration::from_secs(7 * 24 * 3600));
pub static RELAY_HOLD: Knob = Knob::new(Duration::from_secs(20));
pub static RELAY_ANSWER: Knob = Knob::new(Duration::from_secs(5 * 60));
pub static WRITE_TIMEOUT: Knob = Knob::new(Duration::from_secs(30));

static PART_STREAMS: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
type BeforeStartHook = Box<dyn Fn(&str) + Send + Sync>;

#[cfg(test)]
static BEFORE_START: Mutex<Option<BeforeStartHook>> = Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_before_start(hook: Option<BeforeStartHook>) {
    *BEFORE_START.lock() = hook;
}

/// Go `hostd.SocketPath(dir)`.
///
/// Uses `<dir>/sock` when shorter than 100 bytes; otherwise hashes `dir` into
/// `$HOME/.switchboard-hostd/<hash>.sock` (when < 100 bytes) or
/// `/tmp/switchboard-hostd-<uid>/<hash>.sock`.
pub fn socket_path(dir: &Path) -> PathBuf {
    let p = dir.join("sock");
    if p.to_string_lossy().len() < 100 {
        return p;
    }
    let dir_s = dir.to_string_lossy();
    let sum = Sha256::digest(dir_s.as_bytes());
    let name = format!("{}.sock", hex::encode(&sum[..8]));
    if let Some(home) = sys::user_home_dir() {
        let q = home.join(".switchboard-hostd").join(&name);
        if q.to_string_lossy().len() < 100 {
            return q;
        }
    }
    PathBuf::from("/tmp")
        .join(format!("switchboard-hostd-{}", sys::current_uid()))
        .join(name)
}

/// Go `socketDir(path)`: ensures parent directory exists with mode `0700` owned by current user.
pub fn socket_dir(path: &Path) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    sys::mkdir_all_mode(dir, 0o700)?;
    let st = fs::symlink_metadata(dir)?;
    if !st.is_dir() || sys::mode_perm(&st) != 0o700 || !sys::owned_by_me(&st) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private folder of this user", dir.display()),
        ));
    }
    Ok(())
}

/// Go `socketOK(path)`: validates parent directory is owned by current user and not group/world writable.
pub fn socket_ok(path: &Path) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let st = fs::symlink_metadata(dir)?;
    if !st.is_dir() || !sys::owned_by_me(&st) || (sys::mode_perm(&st) & 0o022) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not this user's private folder", dir.display()),
        ));
    }
    if let Ok(st) = fs::symlink_metadata(path) {
        if !sys::owned_by_me(&st) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} belongs to another user", path.display()),
            ));
        }
    }
    Ok(())
}

/// Server-side client connection handle (Go `sconn`).
pub struct SConn {
    pub(crate) id: u64,
    wmu: Mutex<()>,
    transport: Arc<dyn Transport>,
    done_tx: Mutex<Option<Sender<()>>>,
    done_rx: Receiver<()>,
    timeout: Option<Duration>,
    pub(crate) relay: AtomicBool,
}

impl SConn {
    pub fn new(id: u64, transport: Arc<dyn Transport>, timeout: Option<Duration>) -> Arc<Self> {
        let (done_tx, done_rx) = bounded(0);
        Arc::new(Self {
            id,
            wmu: Mutex::new(()),
            transport,
            done_tx: Mutex::new(Some(done_tx)),
            done_rx,
            timeout,
            relay: AtomicBool::new(false),
        })
    }

    pub fn close_done(&self) {
        let _ = self.done_tx.lock().take();
    }

    pub fn send(&self, m: &Msg) -> io::Result<()> {
        let lines = frames(
            m,
            || PART_STREAMS.fetch_add(1, Ordering::Relaxed) + 1,
            true,
        );
        for line in lines {
            self.write_line(&line)?;
        }
        Ok(())
    }

    fn write_line(&self, b: &[u8]) -> io::Result<()> {
        let _guard = self.wmu.lock();
        let limit = self.timeout.unwrap_or_else(|| WRITE_TIMEOUT.get());
        self.transport.set_write_timeout(Some(limit));
        let mut buf = Vec::with_capacity(b.len() + 1);
        buf.extend_from_slice(b);
        buf.push(b'\n');
        let res = self.transport.write_all(&buf).and_then(|()| self.transport.flush());
        if res.is_err() {
            self.transport.close();
        }
        res
    }
}

struct InOp {
    data: Vec<u8>,
    close: bool,
}

pub(crate) struct SProcState {
    pub(crate) seq: u64,
    pub(crate) in_seq: u64,
    pub(crate) out_seq: u64,
    pub(crate) log: Option<File>,
    pub(crate) log_path: PathBuf,
    pub(crate) log_size: i64,
    pub(crate) cut: bool,
    pub(crate) conn: Option<Arc<SConn>>,
    pub(crate) exited: bool,
    pub(crate) exited_at: Instant,
    pub(crate) exit: ExitInfo,
    pub(crate) last_out: Instant,
    pub(crate) tail: Vec<LogLine>,
    pub(crate) tail_size: usize,
    pub(crate) tail_dropped: u64,
    pub(crate) proc: Option<Arc<dyn Proc>>,
}

struct InQueue {
    q: VecDeque<InOp>,
    done: bool,
}

pub(crate) struct SProc {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) note: String,
    pub(crate) started: GoTime,
    pub(crate) mu: Mutex<SProcState>,
    in_mu: Mutex<InQueue>,
    in_cv: Condvar,
}

impl SProc {
    pub(crate) fn new(id: String, key: String, note: String, log: Option<File>, log_path: PathBuf) -> Arc<Self> {
        let now = Instant::now();
        Arc::new(Self {
            id,
            key,
            note,
            started: GoTime::now(),
            mu: Mutex::new(SProcState {
                seq: 0,
                in_seq: 0,
                out_seq: 0,
                log,
                log_path,
                log_size: 0,
                cut: false,
                conn: None,
                exited: false,
                exited_at: now,
                exit: ExitInfo::default(),
                last_out: now,
                tail: Vec::new(),
                tail_size: 0,
                tail_dropped: 0,
                proc: None,
            }),
            in_mu: Mutex::new(InQueue {
                q: VecDeque::new(),
                done: false,
            }),
            in_cv: Condvar::new(),
        })
    }

    fn log_line(st: &mut SProcState, l: LogLine) {
        if st.log.is_none() {
            return;
        }
        let b = gojson::marshal(&l).unwrap_or_default();
        if !st.cut && st.log_size + (b.len() as i64) + 1 > LOG_CAP {
            st.cut = true;
        }
        if st.cut {
            Self::keep_tail(st, l);
            return;
        }
        if let Some(f) = st.log.as_mut() {
            let mut line = Vec::with_capacity(b.len() + 1);
            line.extend_from_slice(&b);
            line.push(b'\n');
            if let Ok(n) = f.write(&line) {
                st.log_size += n as i64;
            }
        }
    }

    fn keep_tail(st: &mut SProcState, l: LogLine) {
        st.tail_size += l.data.len();
        st.tail.push(l);
        while st.tail_size > TAIL_CAP && st.tail.len() > 1 {
            let dropped = st.tail.remove(0);
            st.tail_size = st.tail_size.saturating_sub(dropped.data.len());
            if !dropped.input {
                st.tail_dropped = dropped.seq;
            }
        }
    }

    fn on_line(&self, b: &[u8]) {
        let (seq, data, conn) = {
            let mut st = self.mu.lock();
            st.seq += 1;
            let seq = st.seq;
            st.out_seq = seq;
            st.last_out = Instant::now();
            let data = b.to_vec();
            Self::log_line(
                &mut st,
                LogLine {
                    seq,
                    input: false,
                    data: data.clone(),
                },
            );
            (seq, data, st.conn.clone())
        };
        if let Some(c) = conn {
            let msg = Msg {
                ev: "line".into(),
                proc: self.id.clone(),
                seq,
                data,
                ..Default::default()
            };
            if c.send(&msg).is_err() {
                let mut st = self.mu.lock();
                if st.conn.as_ref().is_some_and(|cur| cur.id == c.id) {
                    st.conn = None;
                }
            }
        }
    }

    fn feed(&self, op: InOp) {
        {
            let mut g = self.in_mu.lock();
            g.q.push_back(op);
        }
        self.in_cv.notify_one();
    }

    fn run_feeder(self: Arc<Self>, proc: Arc<dyn Proc>) {
        loop {
            let op = {
                let mut g = self.in_mu.lock();
                while g.q.is_empty() && !g.done {
                    self.in_cv.wait(&mut g);
                }
                match g.q.pop_front() {
                    Some(op) => op,
                    None => return,
                }
            };
            if op.close {
                let _ = proc.close_input();
            } else {
                let _ = proc.write(&op.data);
            }
        }
    }

    fn run_wait(self: Arc<Self>, proc: Arc<dyn Proc>) {
        let _ = proc.done().recv();
        let err = proc.err();
        let stderr = proc.stderr();
        let (conn, seq, exit_info) = {
            let mut st = self.mu.lock();
            st.exited = true;
            st.exited_at = Instant::now();
            {
                let mut iq = self.in_mu.lock();
                iq.done = true;
            }
            self.in_cv.notify_all();
            if let Some(e) = err {
                st.exit.err = err_text(&e);
            }
            st.exit.stderr = stderr;
            (st.conn.clone(), st.seq, st.exit.clone())
        };
        if let Some(c) = conn {
            let msg = Msg {
                ev: "exit".into(),
                proc: self.id.clone(),
                seq,
                res: Some(gojson::marshal_raw(&exit_info)),
                ..Default::default()
            };
            let _ = c.send(&msg);
        }
    }
}

pub(crate) struct ServerState {
    pub(crate) path: String,
    pub(crate) env: Vec<String>,
    pub(crate) procs: HashMap<String, Arc<SProc>>,
    pub(crate) conns: HashMap<u64, Arc<SConn>>,
    pub(crate) last_seen: Instant,
    pub(crate) relay_port: Option<u16>,
    pub(crate) relay_to: Option<u64>,
    pub(crate) relays: HashMap<u64, Sender<HttpRes>>,
    pub(crate) idle_kill: Duration,
}

/// Go `hostd.Server`.
pub struct Server {
    dir: PathBuf,
    build: String,
    local: LocalHost,
    pub(crate) mu: Mutex<ServerState>,
    relay_id: AtomicU64,
    next_proc: AtomicU64,
    next_conn: AtomicU64,
    shutdown: AtomicBool,
}

impl Server {
    pub fn new(dir: impl Into<PathBuf>, build: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            dir: dir.into(),
            build: build.into(),
            local: LocalHost::new(),
            mu: Mutex::new(ServerState {
                path: String::new(),
                env: Vec::new(),
                procs: HashMap::new(),
                conns: HashMap::new(),
                last_seen: Instant::now(),
                relay_port: None,
                relay_to: None,
                relays: HashMap::new(),
                idle_kill: Duration::ZERO,
            }),
            relay_id: AtomicU64::new(0),
            next_proc: AtomicU64::new(0),
            next_conn: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
        })
    }

    pub(crate) fn clear_logs(&self) -> io::Result<()> {
        let logs = self.dir.join("logs");
        if logs.exists() {
            fs::remove_dir_all(&logs)?;
        }
        sys::mkdir_all_mode(&logs, 0o700)
    }

    /// Run the daemon listening on the Unix domain socket in `self.dir`.
    #[cfg(unix)]
    pub fn serve(self: &Arc<Self>) -> io::Result<()> {
        use std::os::unix::net::{UnixListener, UnixStream};

        sys::mkdir_all_mode(&self.dir, 0o700)?;
        let _lock = sys::lock_dir(&self.dir.join("daemon.lock")).map_err(|_| {
            io::Error::new(io::ErrorKind::AlreadyExists, "a daemon is already running")
        })?;
        let path = socket_path(&self.dir);
        if UnixStream::connect(&path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a daemon is already running",
            ));
        }
        self.clear_logs()?;
        let _ = sys::set_mode(&self.dir, 0o700);
        socket_dir(&path)?;
        let _ = fs::remove_file(&path);
        let old = sys::umask(0o077);
        let ln = UnixListener::bind(&path);
        sys::umask(old);
        let ln = ln?;
        let _ = sys::set_mode(&path, 0o600);

        let reaper_self = self.clone();
        let wake_path = path.clone();
        thread::spawn(move || {
            loop {
                for _ in 0..300 {
                    if reaper_self.shutdown.load(Ordering::Relaxed) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                if reaper_self.reap_once() {
                    reaper_self.shutdown.store(true, Ordering::SeqCst);
                    let _ = UnixStream::connect(&wake_path);
                    let _ = reaper_self.clear_logs();
                    return;
                }
            }
        });

        for incoming in ln.incoming() {
            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }
            let Ok(stream) = incoming else {
                break;
            };
            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }
            let srv = self.clone();
            let transport: Arc<dyn Transport> =
                Arc::new(crate::transport::UnixTransport::new(stream));
            thread::spawn(move || srv.serve_conn(transport));
        }
        let _ = fs::remove_file(&path);
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn serve(self: &Arc<Self>) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unix domain sockets are not supported on this platform",
        ))
    }

    pub fn stop(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        {
            let _ = std::os::unix::net::UnixStream::connect(socket_path(&self.dir));
        }
    }

    pub(crate) fn proc_list(&self, st: &ServerState) -> Vec<Arc<SProc>> {
        st.procs.values().cloned().collect()
    }

    pub(crate) fn proc(&self, id: &str) -> Option<Arc<SProc>> {
        self.mu.lock().procs.get(id).cloned()
    }

    pub(crate) fn reap_once(&self) -> bool {
        let (alone, since, mut limit, procs) = {
            let st = self.mu.lock();
            (
                st.conns.is_empty(),
                st.last_seen.elapsed(),
                st.idle_kill,
                self.proc_list(&st),
            )
        };
        if limit.is_zero() {
            limit = IDLE_KILL.get();
        }
        let keep_exited = KEEP_EXITED.get();
        let idle_exit = IDLE_EXIT.get();

        let mut quiet = Vec::new();
        let mut live = 0usize;
        for p in procs {
            let st = p.mu.lock();
            if st.exited && st.exited_at.elapsed() < keep_exited {
                live += 1;
            }
            if !st.exited {
                live += 1;
                if alone && since > limit && st.last_out.elapsed() > limit {
                    quiet.push(p.clone());
                }
            }
        }
        for p in quiet {
            let handle = {
                let mut st = p.mu.lock();
                st.exit.reaped = true;
                st.proc.clone()
            };
            if let Some(h) = handle {
                h.kill();
            }
        }
        alone && live == 0 && since > idle_exit
    }

    pub fn serve_conn(self: &Arc<Self>, transport: Arc<dyn Transport>) {
        let cid = self.next_conn.fetch_add(1, Ordering::Relaxed) + 1;
        let conn = SConn::new(cid, transport.clone(), None);
        {
            self.mu.lock().conns.insert(cid, conn.clone());
        }

        let mut reader = WireLineReader::new(TransportReader(transport.clone()));
        let mut parts: HashMap<u64, Vec<u8>> = HashMap::new();

        while let Some(line) = reader.next_line() {
            let Some(mut m) = Msg::decode(&line) else {
                continue;
            };
            if m.part {
                let entry = parts.entry(m.id).or_default();
                entry.extend_from_slice(&m.data);
                if m.more {
                    continue;
                }
                let whole = parts.remove(&m.id).unwrap_or_default();
                let Some(full) = Msg::decode(&whole) else {
                    continue;
                };
                m = full;
            }
            match m.op.as_str() {
                "write" | "close" | "kill" => {
                    let res = self.proc_io(&m);
                    self.reply(&conn, &m, res);
                }
                _ => {
                    let srv = self.clone();
                    let c = conn.clone();
                    thread::spawn(move || srv.handle(&c, m));
                }
            }
        }

        // Cleanup connection state.
        transport.close();
        conn.close_done();
        let procs = {
            let mut st = self.mu.lock();
            st.conns.remove(&cid);
            if st.relay_to == Some(cid) {
                st.relay_to = None;
            }
            st.last_seen = Instant::now();
            self.proc_list(&st)
        };
        for p in procs {
            let mut pst = p.mu.lock();
            if pst.conn.as_ref().is_some_and(|c| c.id == cid) {
                pst.conn = None;
            }
        }
    }

    fn reply(&self, c: &SConn, m: &Msg, res: HostResult<Option<Box<RawValue>>>) {
        if m.id == 0 {
            return;
        }
        let mut out = Msg {
            id: m.id,
            ..Default::default()
        };
        match res {
            Err(e) => {
                out.err = err_text(&e);
                out.kind = err_kind(&e).into();
            }
            Ok(Some(raw)) => {
                out.res = Some(raw);
            }
            Ok(None) => {}
        }
        let _ = c.send(&out);
    }

    pub(crate) fn proc_io(&self, m: &Msg) -> HostResult<Option<Box<RawValue>>> {
        let Some(p) = self.proc(&m.proc) else {
            return Err(HostError::Gone);
        };
        if m.seq != 0 {
            let mut st = p.mu.lock();
            if m.seq <= st.in_seq {
                return Ok(None);
            }
            st.in_seq = m.seq;
        }
        match m.op.as_str() {
            "write" => {
                {
                    let mut st = p.mu.lock();
                    st.seq += 1;
                    let seq = st.seq;
                    let trimmed = trim_right_nl(&m.data);
                    SProc::log_line(
                        &mut st,
                        LogLine {
                            seq,
                            input: true,
                            data: slim_input(trimmed),
                        },
                    );
                }
                p.feed(InOp {
                    data: m.data.clone(),
                    close: false,
                });
            }
            "close" => {
                p.feed(InOp {
                    data: Vec::new(),
                    close: true,
                });
            }
            "kill" => {
                let proc_handle = p.mu.lock().proc.clone();
                if let Some(h) = proc_handle {
                    thread::spawn(move || h.kill());
                }
            }
            _ => {}
        }
        Ok(None)
    }

    pub(crate) fn handle(self: &Arc<Self>, c: &Arc<SConn>, m: Msg) {
        let ctx = Ctx::background();
        let res: HostResult<Option<Box<RawValue>>> = match m.op.as_str() {
            "hello" => Ok(Some(gojson::marshal_raw(&Hello {
                version: VERSION,
                build: self.build.clone(),
                pid: std::process::id() as i64,
            }))),
            "ping" => Ok(Some(gojson::marshal_raw(&"pong"))),
            "config" => {
                let raw = m.args_str().unwrap_or("");
                match gojson::unmarshal::<Config>(raw) {
                    Ok(cfg) => {
                        let mut st = self.mu.lock();
                        if cfg.idle_kill > 0 {
                            st.idle_kill = Duration::from_nanos(cfg.idle_kill as u64);
                        }
                        if !cfg.path.is_empty() {
                            st.path = cfg.path;
                        }
                        if let Some(env) = cfg.env {
                            st.env = env;
                        }
                        Ok(None)
                    }
                    Err(e) => Err(HostError::Other(e.to_string())),
                }
            }
            "info" => self
                .local
                .info(&ctx)
                .map(|info| Some(gojson::marshal_raw(&WireInfo::from(&info)))),
            "run" => {
                let raw = m.args_str().unwrap_or("");
                match gojson::unmarshal::<WireCmd>(raw) {
                    Ok(wcmd) => {
                        let (mut cmd, raw_max) = wcmd.into_cmd();
                        cmd.env = self.with_login(&cmd.env);
                        self.local
                            .run_with_max(&ctx, cmd, raw_max)
                            .map(|r| Some(gojson::marshal_raw(&WireResult::from(r))))
                    }
                    Err(e) => Err(HostError::Other(e.to_string())),
                }
            }
            "start" => {
                let raw = m.args_str().unwrap_or("");
                match gojson::unmarshal::<StartArgs>(raw) {
                    Ok(a) => self
                        .start_proc(Spec::from(a.spec))
                        .map(|r| Some(gojson::marshal_raw(&r))),
                    Err(e) => Err(HostError::Other(e.to_string())),
                }
            }
            "attach" => self
                .attach(c, &m.proc, m.seq)
                .map(|info| Some(gojson::marshal_raw(&info))),
            "detach" => {
                if let Some(p) = self.proc(&m.proc) {
                    let mut st = p.mu.lock();
                    if st.conn.as_ref().is_some_and(|cur| cur.id == c.id) {
                        st.conn = None;
                    }
                }
                Ok(None)
            }
            "forget" => {
                self.forget(&m.proc);
                Ok(None)
            }
            "procs" => {
                let list = self.list();
                let raw = if list.is_empty() {
                    gojson::raw_from_bytes(b"null".to_vec())
                } else {
                    gojson::marshal_raw(&list)
                };
                Ok(Some(raw))
            }
            "log" => self.read_log(&m.proc).map(|lines| {
                let raw = if lines.is_empty() {
                    gojson::raw_from_bytes(b"null".to_vec())
                } else {
                    gojson::marshal_raw(&lines)
                };
                Some(raw)
            }),
            "readfile" | "writefile" | "stat" | "remove" | "removeall" | "mkdir" | "realpath"
            | "copyfile" | "tempfile" | "readat" | "append" | "tempin" | "commit" => {
                let raw = m.args_str().unwrap_or("");
                match gojson::unmarshal::<FileArgs>(raw) {
                    Ok(a) => self.file_op(&ctx, &m.op, a),
                    Err(e) => Err(HostError::Other(e.to_string())),
                }
            }
            "load" => Ok(Some(gojson::marshal_raw(&read_load()))),
            "usage" => {
                let raw = m.args_str().unwrap_or("");
                match gojson::unmarshal::<Vec<i32>>(raw) {
                    Ok(pids) => self
                        .local
                        .usage(&ctx, &pids)
                        .map(|u| Some(gojson::marshal_raw(&u))),
                    Err(e) => Err(HostError::Other(e.to_string())),
                }
            }
            "repo" => {
                let raw = m.args_str().unwrap_or("[]");
                self.repo_call(&m.kind, raw).map(Some)
            }
            "relay" => self
                .open_relay(c)
                .map(|port| Some(gojson::marshal_raw(&port))),
            "http" => {
                let raw = m.args_str().unwrap_or("");
                match gojson::unmarshal::<HttpRes>(raw) {
                    Ok(r) => {
                        let ch = self.mu.lock().relays.get(&m.seq).cloned();
                        if let Some(tx) = ch {
                            let _ = tx.try_send(r);
                        }
                        Ok(None)
                    }
                    Err(e) => Err(HostError::Other(e.to_string())),
                }
            }
            other => Err(HostError::Other(format!(
                "unknown op {}",
                gojson::go_quote(other)
            ))),
        };
        self.reply(c, &m, res);
    }

    fn file_op(&self, ctx: &Ctx, op: &str, a: FileArgs) -> HostResult<Option<Box<RawValue>>> {
        match op {
            "readfile" => {
                let b = self.local.read_file(ctx, &a.path, a.max)?;
                let raw = if b.is_empty() {
                    gojson::marshal_raw(&"")
                } else {
                    use base64::engine::general_purpose::STANDARD;
                    use base64::Engine;
                    gojson::marshal_raw(&STANDARD.encode(&b))
                };
                Ok(Some(raw))
            }
            "writefile" => {
                write_atomic(Path::new(&a.path), &a.data, a.mode).map_err(HostError::from)?;
                Ok(None)
            }
            "stat" => {
                let fi = self.local.stat(ctx, &a.path)?;
                Ok(Some(gojson::marshal_raw(&WireFileInfo::from(&fi))))
            }
            "remove" => {
                self.local.remove(ctx, &a.path)?;
                Ok(None)
            }
            "removeall" => {
                self.local.remove_all(ctx, &a.path)?;
                Ok(None)
            }
            "mkdir" => {
                self.local.mkdir_all(ctx, &a.path, a.mode)?;
                Ok(None)
            }
            "realpath" => {
                let s = self.local.real_path(ctx, &a.path)?;
                Ok(Some(gojson::marshal_raw(&s)))
            }
            "copyfile" => {
                self.local.copy_file(ctx, &a.path, &a.to)?;
                Ok(None)
            }
            "tempfile" => {
                let s = self.local.temp_file(ctx, &a.path)?;
                Ok(Some(gojson::marshal_raw(&s)))
            }
            "readat" => {
                let b = self.local.read_at(ctx, &a.path, a.off, a.max.max(0) as usize)?;
                use base64::engine::general_purpose::STANDARD;
                use base64::Engine;
                Ok(Some(gojson::marshal_raw(&STANDARD.encode(&b))))
            }
            "append" => {
                self.local.append(ctx, &a.path, &a.data)?;
                Ok(None)
            }
            "tempin" => {
                let target = Path::new(&a.path);
                let dir = target.parent().unwrap_or_else(|| Path::new("."));
                let base = target
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("tmp");
                let prefix = format!(".{base}.");
                let (f, p) = create_temp_in(dir, &prefix).map_err(HostError::from)?;
                drop(f);
                Ok(Some(gojson::marshal_raw(&p.to_string_lossy().as_ref())))
            }
            "commit" => {
                if a.mode != 0 {
                    sys::set_mode(Path::new(&a.path), a.mode).map_err(HostError::from)?;
                }
                fs::rename(&a.path, &a.to).map_err(HostError::from)?;
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn repo_call(&self, name: &str, raw_args: &str) -> HostResult<Box<RawValue>> {
        let (path, env) = {
            let st = self.mu.lock();
            (st.path.clone(), st.env.clone())
        };
        let host = LoginPathHost {
            local: &self.local,
            path,
            env,
        };
        let direct = DirectRepo::new(&host);
        dispatch_repo(&direct, name, raw_args)
    }

    pub(crate) fn start_proc(&self, mut spec: Spec) -> HostResult<StartRes> {
        let now_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let n = self.next_proc.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("{}-{}", base36(now_ns), base36(n));
        let log_path = self.dir.join("logs").join(format!("{id}.log"));
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let log_file = opts.open(&log_path).map_err(HostError::from)?;

        spec.env = self.with_login(&spec.env);
        let sp = SProc::new(
            id.clone(),
            spec.key.clone(),
            spec.note.clone(),
            Some(log_file),
            log_path.clone(),
        );
        {
            self.mu.lock().procs.insert(id.clone(), sp.clone());
        }

        #[cfg(test)]
        {
            let hook_res = {
                let g = BEFORE_START.lock();
                g.as_ref().map(|f| f as *const _)
            };
            if hook_res.is_some() {
                // Clone not needed if we invoke under a temp take or call safely:
                let hook = BEFORE_START.lock().take();
                if let Some(f) = hook {
                    f(&id);
                    *BEFORE_START.lock() = Some(f);
                }
            }
        }

        let sp_line = sp.clone();
        let proc_res = self.local.start(
            spec,
            Box::new(move |b| {
                sp_line.on_line(b);
            }),
        );
        let p = match proc_res {
            Ok(p) => p,
            Err(e) => {
                self.mu.lock().procs.remove(&id);
                {
                    let mut st = sp.mu.lock();
                    let _ = st.log.take();
                }
                let _ = fs::remove_file(&log_path);
                return Err(e);
            }
        };

        {
            sp.mu.lock().proc = Some(p.clone());
        }
        let kept = {
            let st = self.mu.lock();
            st.procs.get(&id).is_some_and(|x| Arc::ptr_eq(x, &sp))
        };
        if !kept {
            p.kill();
            return Err(HostError::Gone);
        }

        let pid = p.pid() as i64;
        let sp_feed = sp.clone();
        let p_feed = p.clone();
        thread::spawn(move || sp_feed.run_feeder(p_feed));
        let sp_wait = sp.clone();
        let p_wait = p;
        thread::spawn(move || sp_wait.run_wait(p_wait));

        Ok(StartRes { proc: id, pid })
    }

    pub(crate) fn attach(&self, c: &Arc<SConn>, id: &str, after: u64) -> HostResult<ProcInfo> {
        let Some(p) = self.proc(id) else {
            return Err(HostError::Gone);
        };
        let mut st = p.mu.lock();
        if let Some(f) = st.log.as_ref() {
            let _ = f.sync_all();
        }
        let mut missing = false;
        if after < st.seq {
            let lines = read_log_file(&st.log_path).map_err(HostError::from)?;
            missing = st.cut && st.tail_dropped > after;
            let send_lines = |lines: &[LogLine]| -> HostResult<()> {
                for l in lines {
                    if l.seq <= after || l.input {
                        continue;
                    }
                    c.send(&Msg {
                        ev: "line".into(),
                        proc: id.into(),
                        seq: l.seq,
                        data: l.data.clone(),
                        ..Default::default()
                    })
                    .map_err(HostError::from)?;
                }
                Ok(())
            };
            send_lines(&lines)?;
            if missing {
                c.send(&Msg {
                    ev: "gap".into(),
                    proc: id.into(),
                    ..Default::default()
                })
                .map_err(HostError::from)?;
            }
            send_lines(&st.tail)?;
        }
        st.conn = Some(c.clone());
        let info = ProcInfo {
            proc: id.into(),
            key: p.key.clone(),
            note: p.note.clone(),
            in_seq: st.in_seq,
            pid: st.proc.as_ref().map(|h| h.pid() as i64).unwrap_or(0),
            seq: st.seq,
            exited: st.exited,
            started: p.started,
            cut: missing,
        };
        if st.exited {
            let exit_msg = Msg {
                ev: "exit".into(),
                proc: id.into(),
                seq: st.seq,
                res: Some(gojson::marshal_raw(&st.exit)),
                ..Default::default()
            };
            let c_clone = c.clone();
            thread::spawn(move || {
                let _ = c_clone.send(&exit_msg);
            });
        }
        Ok(info)
    }

    pub(crate) fn read_log(&self, id: &str) -> HostResult<Vec<LogLine>> {
        let Some(p) = self.proc(id) else {
            return Err(HostError::Gone);
        };
        let (path, tail) = {
            let st = p.mu.lock();
            if let Some(f) = st.log.as_ref() {
                let _ = f.sync_all();
            }
            (st.log_path.clone(), st.tail.clone())
        };
        let mut lines = read_log_file(&path).map_err(HostError::from)?;
        lines.extend(tail);
        Ok(lines)
    }

    pub(crate) fn forget(&self, id: &str) {
        let p = self.mu.lock().procs.remove(id);
        let Some(p) = p else {
            return;
        };
        let (exited, proc_handle) = {
            let mut st = p.mu.lock();
            if st.log.take().is_some() {
                let _ = fs::remove_file(&st.log_path);
            }
            (st.exited, st.proc.clone())
        };
        if !exited {
            if let Some(h) = proc_handle {
                h.kill();
            }
        }
    }

    pub(crate) fn list(&self) -> Vec<ProcInfo> {
        let procs = {
            let st = self.mu.lock();
            self.proc_list(&st)
        };
        let mut out = Vec::with_capacity(procs.len());
        for p in procs {
            let st = p.mu.lock();
            out.push(ProcInfo {
                proc: p.id.clone(),
                key: p.key.clone(),
                note: p.note.clone(),
                in_seq: st.in_seq,
                pid: st.proc.as_ref().map(|h| h.pid() as i64).unwrap_or(0),
                seq: st.seq,
                exited: st.exited,
                started: p.started,
                cut: st.cut,
            });
        }
        out
    }

    fn open_relay(self: &Arc<Self>, c: &Arc<SConn>) -> HostResult<u16> {
        let mut st = self.mu.lock();
        st.relay_to = Some(c.id);
        c.relay.store(true, Ordering::SeqCst);
        if let Some(port) = st.relay_port {
            return Ok(port);
        }
        let ln = TcpListener::bind("127.0.0.1:0").map_err(HostError::from)?;
        let port = ln.local_addr().map_err(HostError::from)?.port();
        st.relay_port = Some(port);
        let srv = self.clone();
        thread::spawn(move || {
            for incoming in ln.incoming() {
                let Ok(stream) = incoming else {
                    break;
                };
                let srv = srv.clone();
                thread::spawn(move || srv.handle_relay_http(stream));
            }
        });
        Ok(port)
    }

    pub(crate) fn relay_conn_for(&self, path: &str) -> Option<Arc<SConn>> {
        let tok = path
            .strip_prefix("/mcp/")
            .unwrap_or("")
            .split('/')
            .next()
            .unwrap_or("")
            .split('?')
            .next()
            .unwrap_or("");
        let (procs, last) = {
            let st = self.mu.lock();
            (self.proc_list(&st), st.relay_to)
        };
        let live = |cid: Option<u64>| -> Option<Arc<SConn>> {
            let cid = cid?;
            let st = self.mu.lock();
            let c = st.conns.get(&cid)?;
            if c.relay.load(Ordering::SeqCst) {
                Some(c.clone())
            } else {
                None
            }
        };
        if !tok.is_empty() {
            for p in procs {
                if p.note == tok {
                    let cid = p.mu.lock().conn.as_ref().map(|c| c.id);
                    return live(cid);
                }
            }
        }
        live(last)
    }

    fn handle_relay_http(&self, stream: std::net::TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
        let Ok(req) = read_http_request(&stream, MAX_RELAY_BODY) else {
            return;
        };
        let path_only = req.path.split('?').next().unwrap_or(&req.path).to_string();
        let id = self.relay_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = bounded::<HttpRes>(1);
        {
            self.mu.lock().relays.insert(id, tx);
        }

        let args = gojson::marshal_raw(&req);
        let hold = RELAY_HOLD.get();
        let deadline = Instant::now() + hold;
        let mut via: Option<Arc<SConn>> = None;
        while via.is_none() && Instant::now() < deadline {
            if let Some(c) = self.relay_conn_for(&path_only) {
                let msg = Msg {
                    ev: "http".into(),
                    seq: id,
                    args: Some(args.clone()),
                    ..Default::default()
                };
                if c.send(&msg).is_ok() {
                    via = Some(c);
                    break;
                }
            }
            thread::sleep(Duration::from_millis(200));
        }

        let answer = if let Some(c) = via {
            let timeout = crossbeam_channel::after(RELAY_ANSWER.get());
            select! {
                recv(rx) -> res => res.ok(),
                recv(c.done_rx) -> _ => None,
                recv(timeout) -> _ => None,
            }
        } else {
            None
        };

        {
            self.mu.lock().relays.remove(&id);
        }

        let resp = answer.unwrap_or_else(|| relay_unavailable_response(&req.body));
        let _ = write_http_response(&stream, &resp);
    }

    fn with_login(&self, env: &[String]) -> Vec<String> {
        let st = self.mu.lock();
        let mut out = st.env.clone();
        out.extend_from_slice(env);
        out
    }
}

fn read_log_file(path: &Path) -> io::Result<Vec<LogLine>> {
    let b = fs::read(path)?;
    let mut out = Vec::new();
    for line in b.split(|&c| c == b'\n') {
        if line.is_empty() {
            continue;
        }
        if let Ok(l) = serde_json::from_slice::<LogLine>(line) {
            out.push(l);
        }
    }
    Ok(out)
}

fn write_atomic(path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let base = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("tmp");
    let prefix = format!(".{base}.");
    let (mut f, tmp) = create_temp_in(dir, &prefix)?;
    let res = (|| -> io::Result<()> {
        f.write_all(data)?;
        drop(f);
        if mode != 0 {
            sys::set_mode(&tmp, mode)?;
        }
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn trim_right_nl(mut b: &[u8]) -> &[u8] {
    while let Some(rest) = b.strip_suffix(b"\n") {
        b = rest;
    }
    b
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut buf = Vec::with_capacity(16);
    while n > 0 {
        buf.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    buf.reverse();
    String::from_utf8(buf).unwrap_or_default()
}

/// Host adapter injecting login `PATH` and `env` for `repo` calls (Go `loginPath`).
struct LoginPathHost<'a> {
    local: &'a LocalHost,
    path: String,
    env: Vec<String>,
}

impl Host for LoginPathHost<'_> {
    fn name(&self) -> &str {
        self.local.name()
    }
    fn is_local(&self) -> bool {
        true
    }
    fn state(&self) -> State {
        self.local.state()
    }
    fn info(&self, ctx: &Ctx) -> HostResult<Info> {
        self.local.info(ctx)
    }
    fn run(&self, ctx: &Ctx, mut c: Cmd) -> HostResult<CmdResult> {
        if !self.path.is_empty() && !c.env.iter().any(|kv| kv.starts_with("PATH=")) {
            let mut with_p = Vec::with_capacity(c.env.len() + 1);
            with_p.push(format!("PATH={}", self.path));
            with_p.extend(c.env);
            c.env = with_p;
        }
        if !self.env.is_empty() {
            let mut merged = self.env.clone();
            merged.extend(c.env);
            c.env = merged;
        }
        self.local.run(ctx, c)
    }
    fn start(
        &self,
        s: Spec,
        on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    ) -> HostResult<Arc<dyn Proc>> {
        self.local.start(s, on_line)
    }
    fn read_file(&self, ctx: &Ctx, path: &str, max: i64) -> HostResult<Vec<u8>> {
        self.local.read_file(ctx, path, max)
    }
    fn write_file(&self, ctx: &Ctx, path: &str, data: &[u8], mode: u32) -> HostResult<()> {
        self.local.write_file(ctx, path, data, mode)
    }
    fn stat(&self, ctx: &Ctx, path: &str) -> HostResult<FileInfo> {
        self.local.stat(ctx, path)
    }
    fn remove(&self, ctx: &Ctx, path: &str) -> HostResult<()> {
        self.local.remove(ctx, path)
    }
    fn remove_all(&self, ctx: &Ctx, path: &str) -> HostResult<()> {
        self.local.remove_all(ctx, path)
    }
    fn mkdir_all(&self, ctx: &Ctx, path: &str, mode: u32) -> HostResult<()> {
        self.local.mkdir_all(ctx, path, mode)
    }
    fn real_path(&self, ctx: &Ctx, path: &str) -> HostResult<String> {
        self.local.real_path(ctx, path)
    }
    fn copy_file(&self, ctx: &Ctx, src: &str, dst: &str) -> HostResult<()> {
        self.local.copy_file(ctx, src, dst)
    }
    fn temp_file(&self, ctx: &Ctx, prefix: &str) -> HostResult<String> {
        self.local.temp_file(ctx, prefix)
    }
    fn read_at(&self, ctx: &Ctx, path: &str, off: i64, n: usize) -> HostResult<Vec<u8>> {
        self.local.read_at(ctx, path, off, n)
    }
    fn append(&self, ctx: &Ctx, path: &str, data: &[u8]) -> HostResult<()> {
        self.local.append(ctx, path, data)
    }
    fn load(&self, ctx: &Ctx) -> HostResult<Load> {
        self.local.load(ctx)
    }
    fn usage(&self, ctx: &Ctx, pids: &[i32]) -> HostResult<HashMap<i32, Usage>> {
        self.local.usage(ctx, pids)
    }
    fn relay(&self, ctx: &Ctx, port: u16) -> HostResult<u16> {
        self.local.relay(ctx, port)
    }
}

static CGROUP_LAST: Mutex<sb_sys::CgroupSample> = Mutex::new(sb_sys::CgroupSample {
    usage: Duration::ZERO,
    at: None,
});

/// Go `readLoad()`: reads machine load and overlays Linux cgroup v2 CPU/memory limits if active.
pub fn read_load() -> Load {
    let mut prev = CGROUP_LAST.lock();
    let machine = sb_sys::read_load();
    if let Some((mut l, now)) = sb_sys::read_cgroup_load(*prev, machine.clone()) {
        let first = prev.at.is_none();
        *prev = now;
        if first {
            thread::sleep(Duration::from_millis(200));
            if let Some((l2, now2)) = sb_sys::read_cgroup_load(now, machine) {
                l = l2;
                *prev = now2;
            }
        }
        return sys::load_to_host(l);
    }
    sys::load_to_host(machine)
}

/// Go `hostd.Connect(dir, exe)`: connects stdio to the daemon's Unix socket, starting the
/// daemon in the background if it is not already running.
#[cfg(unix)]
pub fn connect(dir: &Path, exe: &Path) -> io::Result<()> {
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;

    let path = socket_path(dir);
    if let Err(e) = socket_ok(&path) {
        if e.kind() != io::ErrorKind::NotFound {
            return Err(e);
        }
    }
    let stream = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(_) => {
            start_daemon(dir, exe)?;
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut last_err = io::Error::new(io::ErrorKind::TimedOut, "timeout");
            let mut connected = None;
            loop {
                match UnixStream::connect(&path) {
                    Ok(s) => {
                        connected = Some(s);
                        break;
                    }
                    Err(e) => {
                        last_err = e;
                        if Instant::now() >= deadline {
                            break;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
            match connected {
                Some(s) => s,
                None => {
                    return Err(io::Error::new(
                        last_err.kind(),
                        format!("the helper daemon did not start: {last_err}"),
                    ));
                }
            }
        }
    };

    let (done_tx, done_rx) = bounded::<()>(2);
    let mut to_sock = stream.try_clone()?;
    let tx1 = done_tx.clone();
    thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        let _ = io::copy(&mut stdin, &mut to_sock);
        let _ = to_sock.shutdown(Shutdown::Write);
        let _ = tx1.send(());
    });
    let mut from_sock = stream.try_clone()?;
    let tx2 = done_tx;
    thread::spawn(move || {
        let mut stdout = io::stdout().lock();
        let _ = io::copy(&mut from_sock, &mut stdout);
        let _ = stdout.flush();
        let _ = tx2.send(());
    });

    let _ = done_rx.recv();
    let _ = stream.shutdown(Shutdown::Both);
    Ok(())
}

#[cfg(not(unix))]
pub fn connect(_dir: &Path, _exe: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unix domain sockets are not supported on this platform",
    ))
}

fn start_daemon(dir: &Path, exe: &Path) -> io::Result<()> {
    sys::mkdir_all_mode(dir, 0o700)?;
    let log_path = dir.join("daemon.log");
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let logf = opts.open(&log_path)?;
    let logf_err = logf.try_clone()?;

    let mut argv = sys::outside_login();
    argv.push(exe.to_string_lossy().into_owned());
    argv.push("daemon".into());
    argv.push(dir.to_string_lossy().into_owned());

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(logf);
    cmd.stderr(logf_err);
    sys::new_session(&mut cmd);
    let _child = cmd.spawn()?;
    // Detached intentionally (equivalent to Go `cmd.Process.Release()`).
    Ok(())
}

/// Go `hostd.Daemon(dir, build)`.
pub fn daemon(dir: &Path, build: &str) -> io::Result<()> {
    sys::ignore_hup();
    Server::new(dir, build).serve()
}

/// Export `proto::PART_SIZE` helper for convenience.
pub fn part_size() -> usize {
    proto::part_size()
}
