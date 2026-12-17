//! Remote helper daemon client (`Host`, `CProc`, `RpcOps`), ported from `hostd/client.go`.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use crossbeam_channel::{bounded, select, Receiver, Sender};
use parking_lot::Mutex;
use rand::Rng;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;

use sb_hosts::{
    Closer, Cmd, CmdResult, Ctx, FileInfo, Host as HostTrait, HostError, HostResult, HostdExt,
    Info, Load, Proc, Spec, State, Usage, Watcher, CHUNK_SIZE, IDLE_REASON,
};

use crate::gojson;
use crate::http_relay::{relay_url, send_local_http, MAX_RELAY_BODY};
use crate::local::{line as shell_line, redact, remote_command};
use crate::proto::{
    self, frames, kind_err, Config, ExitInfo, FileArgs, Hello, HttpReq, HttpRes, Knob, LogLine,
    Msg, ProcInfo, ProcList, StartArgs, StartRes, WireCmd, WireFileInfo, WireInfo, WireResult,
    WireSpec, KIND_GONE, VERSION,
};
use crate::repo::{Added, Bases, Patch, RepoOps, SetupIn, SetupOut, WorkIn, WorkOut, Worktree};
use crate::transport::{Transport, TransportReader, WireLineReader};

pub static HEARTBEAT_EVERY: Knob = Knob::new(Duration::from_secs(15));
pub static ATTACH_TIMEOUT: Knob = Knob::new(Duration::from_secs(30 * 60));

const RELAY_HTTP_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Factory creating a new transport connection to the remote `switchboard-hostd connect DIR`.
pub type Dialer = Arc<dyn Fn(&Ctx) -> HostResult<Arc<dyn Transport>> + Send + Sync>;

type AckFn = Box<dyn FnOnce(Msg) + Send>;

pub(crate) struct ClientState {
    next: u64,
    pub(crate) wait: HashMap<u64, Sender<Msg>>,
    acks: HashMap<u64, AckFn>,
}

pub(crate) struct Client {
    pub(crate) transport: Arc<dyn Transport>,
    wmu: Mutex<()>,
    pub(crate) mu: Mutex<ClientState>,
    pub(crate) done: Receiver<()>,
}

impl Client {
    pub(crate) fn new(
        transport: Arc<dyn Transport>,
        on_event: Arc<dyn Fn(Msg) + Send + Sync>,
    ) -> Arc<Self> {
        let (done_tx, done_rx) = bounded(0);
        let c = Arc::new(Self {
            transport: transport.clone(),
            wmu: Mutex::new(()),
            mu: Mutex::new(ClientState {
                next: 0,
                wait: HashMap::new(),
                acks: HashMap::new(),
            }),
            done: done_rx,
        });
        let reader_c = c.clone();
        thread::spawn(move || {
            let mut reader = WireLineReader::new(TransportReader(transport));
            let mut parts: HashMap<u64, Vec<u8>> = HashMap::new();
            while let Some(line) = reader.next_line() {
                let Some(mut m) = Msg::decode(&line) else {
                    continue;
                };
                if m.part {
                    let key = if m.stream != 0 {
                        m.stream | (1u64 << 63)
                    } else {
                        m.id
                    };
                    let entry = parts.entry(key).or_default();
                    entry.extend_from_slice(&m.data);
                    if m.more {
                        continue;
                    }
                    let whole = parts.remove(&key).unwrap_or_default();
                    let Some(full) = Msg::decode(&whole) else {
                        continue;
                    };
                    m = full;
                }
                if !m.ev.is_empty() {
                    on_event(m);
                    continue;
                }
                let (ch, ack) = {
                    let mut st = reader_c.mu.lock();
                    let ch = st.wait.remove(&m.id);
                    let ack = st.acks.remove(&m.id);
                    (ch, ack)
                };
                if let Some(tx) = ch {
                    let _ = tx.try_send(m.clone());
                }
                if let Some(f) = ack {
                    f(m);
                }
            }
            drop(done_tx);
        });
        c
    }

    pub(crate) fn send(&self, m: &Msg) -> io::Result<()> {
        let lines = frames(m, || 0, false);
        for line in lines {
            self.write_line(&line)?;
        }
        Ok(())
    }

    fn write_line(&self, b: &[u8]) -> io::Result<()> {
        let _guard = self.wmu.lock();
        let mut buf = Vec::with_capacity(b.len() + 1);
        buf.extend_from_slice(b);
        buf.push(b'\n');
        self.transport.write_all(&buf)?;
        self.transport.flush()
    }

    pub(crate) fn send_ack(&self, mut m: Msg, done: AckFn) -> io::Result<()> {
        let id = {
            let mut st = self.mu.lock();
            st.next += 1;
            let id = st.next;
            m.id = id;
            st.acks.insert(id, done);
            id
        };
        if let Err(e) = self.send(&m) {
            self.mu.lock().acks.remove(&id);
            return Err(e);
        }
        Ok(())
    }

    pub(crate) fn call_msg(&self, ctx: &Ctx, mut m: Msg) -> HostResult<Msg> {
        if let Some(e) = ctx.err() {
            return Err(e);
        }
        let (tx, rx) = bounded::<Msg>(1);
        let id = {
            let mut st = self.mu.lock();
            st.next += 1;
            let id = st.next;
            m.id = id;
            st.wait.insert(id, tx);
            id
        };
        let drop_waiter = || {
            self.mu.lock().wait.remove(&id);
        };
        if self.send(&m).is_err() {
            drop_waiter();
            return Err(HostError::Offline);
        }

        let timeout_rx = ctx.remaining().map(crossbeam_channel::after);
        let cancel_rx = ctx.cancel_receiver();

        let reply = match (cancel_rx, timeout_rx) {
            (Some(crx), Some(trx)) => select! {
                recv(rx) -> r => r.map_err(|_| HostError::Offline),
                recv(self.done) -> _ => Err(HostError::Offline),
                recv(crx) -> _ => Err(HostError::Canceled),
                recv(trx) -> _ => Err(HostError::DeadlineExceeded),
            },
            (Some(crx), None) => select! {
                recv(rx) -> r => r.map_err(|_| HostError::Offline),
                recv(self.done) -> _ => Err(HostError::Offline),
                recv(crx) -> _ => Err(HostError::Canceled),
            },
            (None, Some(trx)) => select! {
                recv(rx) -> r => r.map_err(|_| HostError::Offline),
                recv(self.done) -> _ => Err(HostError::Offline),
                recv(trx) -> _ => Err(HostError::DeadlineExceeded),
            },
            (None, None) => select! {
                recv(rx) -> r => r.map_err(|_| HostError::Offline),
                recv(self.done) -> _ => Err(HostError::Offline),
            },
        };

        match reply {
            Ok(r) => {
                if !r.err.is_empty() {
                    return Err(kind_err(&r.kind, &r.err));
                }
                Ok(r)
            }
            Err(e) => {
                drop_waiter();
                Err(e)
            }
        }
    }

    pub(crate) fn call<T: DeserializeOwned + Default>(&self, ctx: &Ctx, m: Msg) -> HostResult<T> {
        let r = self.call_msg(ctx, m)?;
        match r.res_str() {
            Some(s) if !s.is_empty() => {
                gojson::unmarshal(s).map_err(|e| HostError::Other(e.to_string()))
            }
            _ => Ok(T::default()),
        }
    }

    pub(crate) fn call_void(&self, ctx: &Ctx, m: Msg) -> HostResult<()> {
        self.call_msg(ctx, m)?;
        Ok(())
    }
}

struct HostState {
    c: Option<Arc<Client>>,
    daemon: String,
    state: State,
    last_err: String,
    info: Option<Info>,
    procs: HashMap<String, Arc<CProc>>,
    watchers: Vec<Arc<dyn Fn(State) + Send + Sync>>,
    relay_to: u16,
    relay_at: u16,
    closed: bool,
    suspended: bool,
    started: bool,
    idle_kill: Duration,
}

pub(crate) struct HostInner {
    name: String,
    dial: Option<Dialer>,
    beat: Duration,
    base: Arc<dyn HostTrait>,
    build: String,
    mu: Mutex<HostState>,
    retry_tx: Sender<()>,
    retry_rx: Receiver<()>,
}

/// Remote host client backed by `switchboard-hostd` (Go `hostd.Host`).
///
/// Implements [`sb_hosts::Host`], [`sb_hosts::Watcher`], [`sb_hosts::Closer`], and
/// [`sb_hosts::HostdExt`].
#[derive(Clone)]
pub struct Host {
    pub(crate) inner: Arc<HostInner>,
}

impl Host {
    pub fn new(
        name: impl Into<String>,
        base: Arc<dyn HostTrait>,
        build: impl Into<String>,
        dial: Option<Dialer>,
    ) -> Self {
        let (retry_tx, retry_rx) = bounded(1);
        Self {
            inner: Arc::new(HostInner {
                name: name.into(),
                dial,
                beat: HEARTBEAT_EVERY.get(),
                base,
                build: build.into(),
                mu: Mutex::new(HostState {
                    c: None,
                    daemon: String::new(),
                    state: State::Unreachable,
                    last_err: String::new(),
                    info: None,
                    procs: HashMap::new(),
                    watchers: Vec::new(),
                    relay_to: 0,
                    relay_at: 0,
                    closed: false,
                    suspended: false,
                    started: false,
                    idle_kill: Duration::ZERO,
                }),
                retry_tx,
                retry_rx,
            }),
        }
    }

    pub fn base(&self) -> &Arc<dyn HostTrait> {
        &self.inner.base
    }

    pub fn build(&self) -> &str {
        &self.inner.build
    }

    pub fn target(&self) -> String {
        self.inner.name.clone()
    }

    pub fn terminal(&self, script: &str) -> String {
        let mut argv = vec!["ssh".into(), "-t".into(), self.target()];
        if !script.is_empty() {
            argv.push(remote_command(script));
        }
        shell_line(&argv)
    }

    /// Start the background connection & reconnect loop (Go `Host.Begin`).
    pub fn begin(&self) {
        {
            let mut st = self.inner.mu.lock();
            if st.started {
                return;
            }
            st.started = true;
        }
        let h = self.clone();
        thread::spawn(move || h.keep());
    }

    pub fn procs(&self, ctx: &Ctx) -> HostResult<Vec<ProcInfo>> {
        let list: ProcList = self.call(ctx, Msg::op("procs"))?;
        Ok(list.0)
    }

    pub fn log(&self, ctx: &Ctx, proc_id: &str) -> HostResult<Vec<LogLine>> {
        let raw: Option<Vec<LogLine>> = self.call(
            ctx,
            Msg {
                op: "log".into(),
                proc: proc_id.into(),
                ..Default::default()
            },
        )?;
        Ok(raw.unwrap_or_default())
    }

    pub fn ping(&self, ctx: &Ctx) -> HostResult<()> {
        self.call_void(ctx, Msg::op("ping"))
    }

    pub fn repo(&self) -> RpcOps {
        RpcOps { h: self.clone() }
    }

    /// Start a remote process and return the concrete [`Arc<CProc>`] handle.
    pub fn start_proc(
        &self,
        mut s: Spec,
        on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    ) -> HostResult<Arc<CProc>> {
        s.env = self.with_path(&s.env);
        if s.key.is_empty() {
            s.key = new_key();
        } else {
            s.key = format!("{}-{}", s.key, new_key());
        }
        let args = gojson::marshal_raw(&StartArgs {
            spec: WireSpec::from(&s),
        });
        let Some(c) = self.client() else {
            return Err(HostError::Offline);
        };
        let ctx = Ctx::background().with_timeout(Duration::from_secs(60));
        let res: StartRes = match c.call(
            &ctx,
            Msg {
                op: "start".into(),
                args: Some(args),
                ..Default::default()
            },
        ) {
            Ok(r) => r,
            Err(e) => {
                let h = self.clone();
                let key = s.key;
                thread::spawn(move || h.end_stray(&key));
                return Err(e);
            }
        };
        let p = CProc::new(Some(self.clone()), res.proc.clone(), res.pid as i32, 0, on_line);
        {
            self.inner.mu.lock().procs.insert(res.proc, p.clone());
        }
        let p_attach = p.clone();
        thread::spawn(move || {
            let actx = Ctx::background().with_timeout(ATTACH_TIMEOUT.get());
            let _ = p_attach.reattach(&actx, &c);
        });
        Ok(p)
    }

    /// Adopt an existing daemon process by id (Go `Host.Adopt`).
    pub fn adopt(
        &self,
        ctx: &Ctx,
        id: &str,
        seq: u64,
        on_proc: Option<Box<dyn FnOnce(Arc<CProc>) + Send>>,
        on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    ) -> HostResult<(Arc<CProc>, ProcInfo)> {
        let Some(c) = self.client() else {
            return Err(HostError::Offline);
        };
        let p = CProc::new(Some(self.clone()), id.into(), 0, seq, on_line);
        {
            self.inner.mu.lock().procs.insert(id.into(), p.clone());
        }
        if let Some(cb) = on_proc {
            cb(p.clone());
        }
        let info = match p.attach(ctx, &c) {
            Ok(i) => i,
            Err(e) => {
                self.inner.mu.lock().procs.remove(id);
                return Err(e);
            }
        };
        {
            p.mu.lock().pid = info.pid as i32;
        }
        p.resume(&c, &info);
        Ok((p, info))
    }

    /// Detach all local process handles and drop the connection (Go `Host.Detach`).
    pub fn detach(&self) {
        let c = {
            let mut st = self.inner.mu.lock();
            st.procs.clear();
            st.c.clone()
        };
        if let Some(c) = c {
            c.transport.close();
        }
    }

    /// Transfer active process handles and relay target from `old` into `self` (Go `Host.Inherit`).
    pub fn inherit(&self, old: &Host) {
        let (procs, relay) = {
            let mut ost = old.inner.mu.lock();
            let procs = std::mem::take(&mut ost.procs);
            let relay = ost.relay_to;
            (procs, relay)
        };
        {
            let mut st = self.inner.mu.lock();
            for (k, v) in &procs {
                st.procs.insert(k.clone(), v.clone());
            }
            if st.relay_to == 0 {
                st.relay_to = relay;
            }
        }
        for (id, p) in procs {
            let ended = {
                let mut pst = p.mu.lock();
                pst.h = Some(self.clone());
                pst.attached = false;
                pst.ended
            };
            if ended {
                let mut st = self.inner.mu.lock();
                if st.procs.get(&id).is_some_and(|x| Arc::ptr_eq(x, &p)) {
                    st.procs.remove(&id);
                }
            }
        }
    }

    pub(crate) fn client(&self) -> Option<Arc<Client>> {
        self.inner.mu.lock().c.clone()
    }

    pub(crate) fn call_msg(&self, ctx: &Ctx, m: Msg) -> HostResult<Msg> {
        let Some(c) = self.client() else {
            return Err(HostError::Offline);
        };
        c.call_msg(ctx, m)
    }

    pub(crate) fn call<T: DeserializeOwned + Default>(&self, ctx: &Ctx, m: Msg) -> HostResult<T> {
        let Some(c) = self.client() else {
            return Err(HostError::Offline);
        };
        c.call(ctx, m)
    }

    pub(crate) fn call_void(&self, ctx: &Ctx, m: Msg) -> HostResult<()> {
        let Some(c) = self.client() else {
            return Err(HostError::Offline);
        };
        c.call_void(ctx, m)
    }

    fn set_state(&self, st_new: State, why: &str) {
        let (changed, watchers) = {
            let mut st = self.inner.mu.lock();
            let changed = st.state != st_new;
            st.state = st_new;
            if !why.is_empty() || st_new == State::Connected {
                st.last_err = why.to_string();
            }
            (changed, st.watchers.clone())
        };
        if changed {
            for w in watchers {
                w(st_new);
            }
        }
    }

    fn keep(&self) {
        let mut wait = Duration::from_secs(1);
        loop {
            let (closed, suspended) = {
                let st = self.inner.mu.lock();
                (st.closed, st.suspended)
            };
            if closed {
                self.set_state(State::Unreachable, "disconnected");
                return;
            }
            if suspended {
                self.set_state(State::Unreachable, IDLE_REASON);
                let _ = self.inner.retry_rx.recv();
                continue;
            }
            let ctx = Ctx::background().with_timeout(Duration::from_secs(120));
            match self.connect(&ctx) {
                Ok(c) => {
                    wait = Duration::from_secs(1);
                    let beat_c = c.clone();
                    let beat = self.inner.beat;
                    thread::spawn(move || heartbeat(beat_c, beat));
                    let _ = c.done.recv();
                    {
                        let mut st = self.inner.mu.lock();
                        if st.c.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &c)) {
                            st.c = None;
                            st.relay_at = 0;
                        }
                    }
                    self.set_state(State::Unreachable, "the connection to the helper dropped");
                }
                Err(err) => {
                    self.set_state(State::Unreachable, &redact(&err.to_string()));
                    let timer = crossbeam_channel::after(wait);
                    select! {
                        recv(timer) -> _ => {}
                        recv(self.inner.retry_rx) -> _ => {}
                    }
                    wait = (wait * 2).min(Duration::from_secs(60));
                }
            }
        }
    }

    fn connect(&self, ctx: &Ctx) -> HostResult<Arc<Client>> {
        self.set_state(State::Connecting, "");
        let Some(dial) = self.inner.dial.as_ref() else {
            return Err(HostError::Offline);
        };
        let rw = dial(ctx)?;
        let h_ev = self.clone();
        let c = Client::new(rw.clone(), Arc::new(move |m| h_ev.on_event(m)));

        let hctx = ctx.with_timeout(self.inner.beat * 2);
        let hello: Hello = match c.call(&hctx, Msg::op("hello")) {
            Ok(h) => h,
            Err(e) => {
                rw.close();
                return Err(HostError::Other(format!("the helper did not answer: {e}")));
            }
        };
        if hello.version != VERSION
            || (!self.inner.build.is_empty() && hello.build != self.inner.build)
        {
            rw.close();
            return Err(HostError::Other(format!(
                "the helper is build {}, protocol {}; this Switchboard needs {}, protocol {}",
                hello.build, hello.version, self.inner.build, VERSION
            )));
        }

        let idle_kill = self.inner.mu.lock().idle_kill;
        if !idle_kill.is_zero() {
            let args = gojson::marshal_raw(&Config {
                idle_kill: idle_kill.as_nanos() as i64,
                ..Default::default()
            });
            let _ = c.call_void(
                ctx,
                Msg {
                    op: "config".into(),
                    args: Some(args),
                    ..Default::default()
                },
            );
        }

        let wire_info: WireInfo = match c.call(ctx, Msg::op("info")) {
            Ok(i) => i,
            Err(e) => {
                rw.close();
                return Err(e);
            }
        };
        let mut info: Info = wire_info.into();
        if let Ok(base_info) = self.inner.base.info(ctx) {
            if !base_info.path.is_empty() {
                info.path = base_info.path;
            }
            info.env = base_info.env;
        }
        if !info.path.is_empty() || !info.env.is_empty() {
            let args = gojson::marshal_raw(&Config {
                idle_kill: 0,
                path: info.path.clone(),
                env: if info.env.is_empty() {
                    None
                } else {
                    Some(info.env.clone())
                },
            });
            if let Err(e) = c.call_void(
                ctx,
                Msg {
                    op: "config".into(),
                    args: Some(args),
                    ..Default::default()
                },
            ) {
                rw.close();
                return Err(e);
            }
        }

        // Release h.mu before locking individual processes (prevents lock inversion!).
        let marks: Vec<Arc<CProc>> = { self.inner.mu.lock().procs.values().cloned().collect() };
        for p in marks {
            p.detached();
        }

        let (relay, procs) = {
            let mut st = self.inner.mu.lock();
            st.c = Some(c.clone());
            st.info = Some(info);
            st.daemon = hello.build;
            let relay = st.relay_to;
            let procs: Vec<Arc<CProc>> = st.procs.values().cloned().collect();
            (relay, procs)
        };

        if relay != 0 {
            let _ = self.open_relay(ctx, &c, relay);
        }
        for p in procs {
            let actx = Ctx::background().with_timeout(ATTACH_TIMEOUT.get());
            if let Err(e) = p.reattach(&actx, &c) {
                return Err(HostError::Other(format!("attach {}: {e}", p.id)));
            }
        }
        self.set_state(State::Connected, "");
        Ok(c)
    }

    fn on_event(&self, m: Msg) {
        match m.ev.as_str() {
            "line" | "gap" | "exit" => {
                let p = self.inner.mu.lock().procs.get(&m.proc).cloned();
                if let Some(p) = p {
                    p.event(m);
                }
            }
            "http" => {
                let h = self.clone();
                thread::spawn(move || h.relayed(m));
            }
            _ => {}
        }
    }

    fn path(&self) -> String {
        self.inner
            .mu
            .lock()
            .info
            .as_ref()
            .map(|i| i.path.clone())
            .unwrap_or_default()
    }

    fn with_path(&self, env: &[String]) -> Vec<String> {
        let p = self.path();
        if p.is_empty() {
            return env.to_vec();
        }
        let mut out = Vec::with_capacity(env.len() + 1);
        out.push(format!("PATH={p}"));
        out.extend_from_slice(env);
        out
    }

    fn file_call<T: DeserializeOwned + Default>(
        &self,
        ctx: &Ctx,
        op: &str,
        a: &FileArgs,
    ) -> HostResult<T> {
        let args = gojson::marshal_raw(a);
        let res = self.call(
            ctx,
            Msg {
                op: op.into(),
                args: Some(args),
                ..Default::default()
            },
        );
        match res {
            Err(HostError::NotExist(_)) => Err(HostError::NotExist(format!(
                "open {}: file does not exist",
                a.path
            ))),
            other => other,
        }
    }

    fn file_call_void(&self, ctx: &Ctx, op: &str, a: &FileArgs) -> HostResult<()> {
        let args = gojson::marshal_raw(a);
        let res = self.call_void(
            ctx,
            Msg {
                op: op.into(),
                args: Some(args),
                ..Default::default()
            },
        );
        match res {
            Err(HostError::NotExist(_)) => Err(HostError::NotExist(format!(
                "open {}: file does not exist",
                a.path
            ))),
            other => other,
        }
    }

    fn open_relay(&self, ctx: &Ctx, c: &Client, _port: u16) -> HostResult<u16> {
        let at: u16 = c.call(ctx, Msg::op("relay"))?;
        self.inner.mu.lock().relay_at = at;
        Ok(at)
    }

    fn relayed(&self, m: Msg) {
        let Some(raw) = m.args_str() else {
            return;
        };
        let Ok(req) = gojson::unmarshal::<HttpReq>(raw) else {
            return;
        };
        let port = self.inner.mu.lock().relay_to;
        let res = match relay_url(port, &req.path) {
            Err(_) => HttpRes {
                status: 400,
                ..Default::default()
            },
            Ok(target) => {
                if port == 0 {
                    HttpRes {
                        status: 502,
                        ..Default::default()
                    }
                } else {
                    // Extract the normalized path+query from `http://127.0.0.1:<port><path>`.
                    let prefix = format!("http://127.0.0.1:{port}");
                    let path_and_query = target.strip_prefix(&prefix).unwrap_or(&req.path);
                    send_local_http(
                        port,
                        &req,
                        path_and_query,
                        RELAY_HTTP_TIMEOUT,
                        MAX_RELAY_BODY,
                    )
                    .unwrap_or_else(|_| HttpRes {
                        status: 502,
                        ..Default::default()
                    })
                }
            }
        };
        if let Some(c) = self.client() {
            let _ = c.send(&Msg {
                op: "http".into(),
                seq: m.seq,
                args: Some(gojson::marshal_raw(&res)),
                ..Default::default()
            });
        }
    }

    pub(crate) fn end_stray(&self, key: &str) {
        let deadline = Instant::now() + Duration::from_secs(10 * 60);
        while Instant::now() < deadline {
            if self.client().is_none() {
                thread::sleep(Duration::from_secs(2));
                continue;
            }
            let ctx = Ctx::background().with_timeout(Duration::from_secs(60));
            let mut err = None;
            match self.procs(&ctx) {
                Ok(procs) => {
                    for p in procs {
                        if p.key == key && !p.exited {
                            if let Err(fe) = self.forget(&ctx, &p.proc) {
                                err = Some(fe);
                            }
                        }
                    }
                }
                Err(e) => err = Some(e),
            }
            if err.is_none() {
                return;
            }
            thread::sleep(Duration::from_secs(2));
        }
    }
}

impl Watcher for Host {
    fn on_state(&self, f: Box<dyn Fn(State) + Send + Sync>) {
        self.inner.mu.lock().watchers.push(Arc::from(f));
    }
}

impl Closer for Host {
    fn close(&self) {
        let c = {
            let mut st = self.inner.mu.lock();
            st.closed = true;
            st.c.clone()
        };
        if let Some(c) = c {
            c.transport.close();
        }
        if let Some(closer) = self.inner.base.as_closer() {
            closer.close();
        }
        HostTrait::reconnect(self);
    }
}

impl HostdExt for Host {
    fn daemon_build(&self) -> String {
        self.inner.mu.lock().daemon.clone()
    }

    fn proc_count(&self) -> usize {
        self.inner.mu.lock().procs.len()
    }

    fn set_idle_kill(&self, d: Duration) {
        let c = {
            let mut st = self.inner.mu.lock();
            st.idle_kill = d;
            st.c.clone()
        };
        if let Some(c) = c {
            if !d.is_zero() {
                let args = gojson::marshal_raw(&Config {
                    idle_kill: d.as_nanos() as i64,
                    ..Default::default()
                });
                thread::spawn(move || {
                    let _ = c.call_void(
                        &Ctx::background(),
                        Msg {
                            op: "config".into(),
                            args: Some(args),
                            ..Default::default()
                        },
                    );
                });
            }
        }
    }

    fn forget(&self, ctx: &Ctx, proc_id: &str) -> HostResult<()> {
        self.call_void(
            ctx,
            Msg {
                op: "forget".into(),
                proc: proc_id.into(),
                ..Default::default()
            },
        )
    }

    fn suspend(&self) {
        let c = {
            let mut st = self.inner.mu.lock();
            st.suspended = true;
            st.c.clone()
        };
        self.set_state(State::Unreachable, IDLE_REASON);
        if let Some(hd) = self.inner.base.as_hostd() {
            hd.suspend();
        }
        if let Some(c) = c {
            c.transport.close();
        }
        HostTrait::reconnect(self);
    }

    fn resume(&self) {
        self.inner.mu.lock().suspended = false;
        if let Some(hd) = self.inner.base.as_hostd() {
            hd.resume();
        }
        HostTrait::reconnect(self);
    }

    fn suspended(&self) -> bool {
        self.inner.mu.lock().suspended
    }

    fn refresh(&self) {
        if let Some(hd) = self.inner.base.as_hostd() {
            hd.refresh();
        }
        let c = self.inner.mu.lock().c.clone();
        if let Some(c) = c {
            c.transport.close();
        }
        HostTrait::reconnect(self);
    }

    fn tune_underlying_ssh(&self, idle: Duration, wake: Option<String>) {
        self.inner.base.tune_ssh(idle, wake);
    }
}

impl HostTrait for Host {
    fn name(&self) -> &str {
        &self.inner.name
    }

    fn is_local(&self) -> bool {
        false
    }

    fn state(&self) -> State {
        self.inner.mu.lock().state
    }

    fn info(&self, _ctx: &Ctx) -> HostResult<Info> {
        self.inner
            .mu
            .lock()
            .info
            .clone()
            .ok_or(HostError::Offline)
    }

    fn run(&self, ctx: &Ctx, mut c: Cmd) -> HostResult<CmdResult> {
        c.env = self.with_path(&c.env);
        let args = gojson::marshal_raw(&WireCmd::from(&c));
        let r: WireResult = self.call(
            ctx,
            Msg {
                op: "run".into(),
                args: Some(args),
                ..Default::default()
            },
        )?;
        Ok(r.into())
    }

    fn start(
        &self,
        s: Spec,
        on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    ) -> HostResult<Arc<dyn Proc>> {
        let p = self.start_proc(s, on_line)?;
        Ok(p)
    }

    fn read_file(&self, ctx: &Ctx, path: &str, max: i64) -> HostResult<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let mut n = CHUNK_SIZE;
            if max > 0 {
                let left = max - (out.len() as i64);
                if left <= 0 {
                    return Ok(out);
                }
                n = n.min(left as usize);
            }
            let b = self.read_at(ctx, path, out.len() as i64, n)?;
            let got = b.len();
            out.extend_from_slice(&b);
            if got < n {
                return Ok(out);
            }
        }
    }

    fn write_file(&self, ctx: &Ctx, path: &str, data: &[u8], mode: u32) -> HostResult<()> {
        let tmp: String = self.file_call(
            ctx,
            "tempin",
            &FileArgs {
                path: path.into(),
                ..Default::default()
            },
        )?;
        let mut off = 0;
        while off < data.len() {
            let end = (off + CHUNK_SIZE).min(data.len());
            if let Err(e) = self.append(ctx, &tmp, &data[off..end]) {
                let _ = self.remove(ctx, &tmp);
                return Err(e);
            }
            off = end;
        }
        if let Err(e) = self.file_call_void(
            ctx,
            "commit",
            &FileArgs {
                path: tmp.clone(),
                to: path.into(),
                mode,
                ..Default::default()
            },
        ) {
            let _ = self.remove(ctx, &tmp);
            return Err(e);
        }
        Ok(())
    }

    fn stat(&self, ctx: &Ctx, path: &str) -> HostResult<FileInfo> {
        let fi: WireFileInfo = self.file_call(
            ctx,
            "stat",
            &FileArgs {
                path: path.into(),
                ..Default::default()
            },
        )?;
        Ok(fi.into())
    }

    fn remove(&self, ctx: &Ctx, path: &str) -> HostResult<()> {
        self.file_call_void(
            ctx,
            "remove",
            &FileArgs {
                path: path.into(),
                ..Default::default()
            },
        )
    }

    fn remove_all(&self, ctx: &Ctx, path: &str) -> HostResult<()> {
        self.file_call_void(
            ctx,
            "removeall",
            &FileArgs {
                path: path.into(),
                ..Default::default()
            },
        )
    }

    fn mkdir_all(&self, ctx: &Ctx, path: &str, mode: u32) -> HostResult<()> {
        self.file_call_void(
            ctx,
            "mkdir",
            &FileArgs {
                path: path.into(),
                mode,
                ..Default::default()
            },
        )
    }

    fn real_path(&self, ctx: &Ctx, path: &str) -> HostResult<String> {
        self.file_call(
            ctx,
            "realpath",
            &FileArgs {
                path: path.into(),
                ..Default::default()
            },
        )
    }

    fn copy_file(&self, ctx: &Ctx, src: &str, dst: &str) -> HostResult<()> {
        self.file_call_void(
            ctx,
            "copyfile",
            &FileArgs {
                path: src.into(),
                to: dst.into(),
                ..Default::default()
            },
        )
    }

    fn temp_file(&self, ctx: &Ctx, prefix: &str) -> HostResult<String> {
        self.file_call(
            ctx,
            "tempfile",
            &FileArgs {
                path: prefix.into(),
                ..Default::default()
            },
        )
    }

    fn read_at(&self, ctx: &Ctx, path: &str, off: i64, n: usize) -> HostResult<Vec<u8>> {
        let b64_str: Option<String> = self.file_call(
            ctx,
            "readat",
            &FileArgs {
                path: path.into(),
                off,
                max: n as i64,
                ..Default::default()
            },
        )?;
        match b64_str {
            None => Ok(Vec::new()),
            Some(s) if s.is_empty() => Ok(Vec::new()),
            Some(s) => STANDARD
                .decode(s.as_bytes())
                .map_err(|e| HostError::Other(e.to_string())),
        }
    }

    fn append(&self, ctx: &Ctx, path: &str, data: &[u8]) -> HostResult<()> {
        self.file_call_void(
            ctx,
            "append",
            &FileArgs {
                path: path.into(),
                data: data.to_vec(),
                ..Default::default()
            },
        )
    }

    fn load(&self, ctx: &Ctx) -> HostResult<Load> {
        self.call(ctx, Msg::op("load"))
    }

    fn usage(&self, ctx: &Ctx, pids: &[i32]) -> HostResult<HashMap<i32, Usage>> {
        let args = gojson::marshal_raw(pids);
        let u: Option<HashMap<i32, Usage>> = self.call(
            ctx,
            Msg {
                op: "usage".into(),
                args: Some(args),
                ..Default::default()
            },
        )?;
        Ok(u.unwrap_or_default())
    }

    fn relay(&self, ctx: &Ctx, port: u16) -> HostResult<u16> {
        let Some(c) = self.client() else {
            return Err(HostError::Offline);
        };
        let at = {
            let mut st = self.inner.mu.lock();
            st.relay_to = port;
            st.relay_at
        };
        if at != 0 {
            return Ok(at);
        }
        self.open_relay(ctx, &c, port)
    }

    fn as_watcher(&self) -> Option<&dyn Watcher> {
        Some(self)
    }

    fn as_closer(&self) -> Option<&dyn Closer> {
        Some(self)
    }

    fn last_error(&self) -> String {
        self.inner.mu.lock().last_err.clone()
    }

    fn reconnect(&self) {
        self.inner.base.reconnect();
        let _ = self.inner.retry_tx.try_send(());
    }

    fn as_hostd(&self) -> Option<&dyn HostdExt> {
        Some(self)
    }

    fn terminal(&self, script: &str) -> Option<String> {
        self.inner.base.terminal(script)
    }

    fn suspend(&self) {
        HostdExt::suspend(self);
    }

    fn resume(&self) {
        HostdExt::resume(self);
    }

    fn suspended(&self) -> bool {
        HostdExt::suspended(self)
    }
}

pub(crate) struct CProcState {
    pub(crate) h: Option<Host>,
    pub(crate) pid: i32,
    pub(crate) seq: u64,
    pub(crate) wseq: u64,
    pub(crate) sent: Vec<Msg>,
    pub(crate) queue: Vec<Msg>,
    pub(crate) attached: bool,
    pub(crate) ended: bool,
    pub(crate) err: Option<HostError>,
    pub(crate) stderr: String,
    pub(crate) lost: bool,
    pub(crate) reaped: bool,
    done_tx: Option<Sender<()>>,
}

/// Client-side handle for a process managed by the remote daemon (Go `hostd.cproc`).
pub struct CProc {
    pub(crate) id: String,
    on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    dmu: Mutex<()>,
    smu: Mutex<()>,
    pub(crate) mu: Mutex<CProcState>,
    pub(crate) done: Receiver<()>,
}

impl CProc {
    pub(crate) fn new(
        h: Option<Host>,
        id: String,
        pid: i32,
        seq: u64,
        on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    ) -> Arc<Self> {
        let (done_tx, done_rx) = bounded(0);
        Arc::new(Self {
            id,
            on_line,
            dmu: Mutex::new(()),
            smu: Mutex::new(()),
            mu: Mutex::new(CProcState {
                h,
                pid,
                seq,
                wseq: 0,
                sent: Vec::new(),
                queue: Vec::new(),
                attached: false,
                ended: false,
                err: None,
                stderr: String::new(),
                lost: false,
                reaped: false,
                done_tx: Some(done_tx),
            }),
            done: done_rx,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn ref_str(&self) -> String {
        let h = self.mu.lock().h.clone();
        let build = h.map(|h| h.daemon_build()).unwrap_or_default();
        format!("{build}:{}", self.id)
    }

    pub fn seq(&self) -> u64 {
        self.mu.lock().seq
    }

    pub fn reaped(&self) -> bool {
        let _ = self.done.recv();
        self.mu.lock().reaped
    }

    fn end_locked(st: &mut CProcState, id: &str, me: Option<&Arc<CProc>>) {
        if st.ended {
            return;
        }
        st.ended = true;
        let _ = st.done_tx.take();
        if let Some(h) = st.h.as_ref() {
            let mut hst = h.inner.mu.lock();
            let remove = match (hst.procs.get(id), me) {
                (Some(cur), Some(me)) => Arc::ptr_eq(cur, me),
                (Some(_), None) => true,
                _ => false,
            };
            if remove {
                hst.procs.remove(id);
            }
        }
    }

    fn event(self: &Arc<Self>, m: Msg) {
        let _delivery = self.dmu.lock();
        match m.ev.as_str() {
            "line" => {
                {
                    let mut st = self.mu.lock();
                    if m.seq <= st.seq || st.ended {
                        return;
                    }
                    st.seq = m.seq;
                }
                (self.on_line)(&m.data);
            }
            "gap" => {
                let ended = self.mu.lock().ended;
                if !ended {
                    (self.on_line)(&[]);
                }
            }
            "exit" => {
                let host_opt = {
                    let mut st = self.mu.lock();
                    if st.ended {
                        return;
                    }
                    let e: ExitInfo = m
                        .res_str()
                        .and_then(|s| gojson::unmarshal(s).ok())
                        .unwrap_or_default();
                    if !e.err.is_empty() {
                        st.err = Some(HostError::Other(e.err));
                    }
                    st.stderr = e.stderr;
                    st.reaped = e.reaped;
                    Self::end_locked(&mut st, &self.id, Some(self));
                    st.h.clone()
                };
                if let Some(h) = host_opt {
                    if let Some(c) = h.client() {
                        let _ = c.send(&Msg {
                            op: "forget".into(),
                            proc: self.id.clone(),
                            ..Default::default()
                        });
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn attach(&self, ctx: &Ctx, c: &Client) -> HostResult<ProcInfo> {
        let seq = self.mu.lock().seq;
        c.call(
            ctx,
            Msg {
                op: "attach".into(),
                proc: self.id.clone(),
                seq,
                ..Default::default()
            },
        )
    }

    pub(crate) fn reattach(self: &Arc<Self>, ctx: &Ctx, c: &Client) -> HostResult<()> {
        let info = match self.attach(ctx, c) {
            Ok(i) => i,
            Err(err) => {
                let link_failed = matches!(
                    err,
                    HostError::Offline | HostError::DeadlineExceeded | HostError::Canceled
                );
                if matches!(err, HostError::Gone) || !link_failed {
                    let mut st = self.mu.lock();
                    st.lost = true;
                    Self::end_locked(&mut st, &self.id, Some(self));
                    return Ok(());
                }
                c.transport.close();
                return Err(err);
            }
        };
        self.resume(c, &info);
        Ok(())
    }

    pub(crate) fn resume(self: &Arc<Self>, c: &Client, info: &ProcInfo) {
        let _send_guard = self.smu.lock();
        let again = {
            let mut st = self.mu.lock();
            if st.wseq < info.in_seq {
                st.wseq = info.in_seq;
            }
            let mut again = Vec::new();
            for m in std::mem::take(&mut st.sent) {
                if m.seq > info.in_seq {
                    again.push(m);
                }
            }
            again.extend(std::mem::take(&mut st.queue));
            again
        };
        for (i, m) in again.iter().enumerate() {
            if !self.send_one(c, m.clone()) {
                let mut st = self.mu.lock();
                let mut rest = again[i + 1..].to_vec();
                rest.extend(std::mem::take(&mut st.queue));
                st.queue = rest;
                return;
            }
        }
        self.mu.lock().attached = true;
    }

    fn send_one(self: &Arc<Self>, c: &Client, mut m: Msg) -> bool {
        let seq = {
            let mut st = self.mu.lock();
            if m.seq == 0 {
                st.wseq += 1;
                m.seq = st.wseq;
            }
            let seq = m.seq;
            st.sent.push(m.clone());
            seq
        };
        let me = self.clone();
        let res = c.send_ack(
            m,
            Box::new(move |r| {
                if !r.err.is_empty() && r.kind != KIND_GONE {
                    return;
                }
                let mut st = me.mu.lock();
                st.sent.retain(|x| x.seq > seq);
            }),
        );
        res.is_ok()
    }

    pub(crate) fn detached(&self) {
        self.mu.lock().attached = false;
    }

    fn io_op(&self, mut m: Msg) -> HostResult<()> {
        m.proc = self.id.clone();
        let _send_guard = self.smu.lock();
        let c = {
            let mut st = self.mu.lock();
            if st.ended {
                return Err(HostError::Other("the process exited".into()));
            }
            let c = st.h.as_ref().and_then(|h| h.client());
            if c.is_none() || !st.attached || !st.queue.is_empty() {
                st.queue.push(m);
                return Ok(());
            }
            c.unwrap()
        };
        // Send with self.mu released (cannot construct Arc<CProc> from &self, so replicate send_one).
        let seq = {
            let mut st = self.mu.lock();
            if m.seq == 0 {
                st.wseq += 1;
                m.seq = st.wseq;
            }
            let seq = m.seq;
            st.sent.push(m.clone());
            seq
        };
        let h_opt = self.mu.lock().h.clone();
        let id = self.id.clone();
        let _ = c.send_ack(
            m,
            Box::new(move |r| {
                if !r.err.is_empty() && r.kind != KIND_GONE {
                    return;
                }
                if let Some(h) = h_opt {
                    let p_opt = h.inner.mu.lock().procs.get(&id).cloned();
                    if let Some(p) = p_opt {
                        p.mu.lock().sent.retain(|x| x.seq > seq);
                    }
                }
            }),
        );
        Ok(())
    }
}

impl Proc for CProc {
    fn write(&self, line: &[u8]) -> HostResult<()> {
        self.io_op(Msg {
            op: "write".into(),
            data: line.to_vec(),
            ..Default::default()
        })
    }

    fn close_input(&self) -> HostResult<()> {
        self.io_op(Msg::op("close"))
    }

    fn done(&self) -> Receiver<()> {
        self.done.clone()
    }

    fn err(&self) -> Option<HostError> {
        let _ = self.done.recv();
        let st = self.mu.lock();
        st.err.as_ref().map(|e| match e {
            HostError::Offline => HostError::Offline,
            HostError::Gone => HostError::Gone,
            HostError::Canceled => HostError::Canceled,
            HostError::DeadlineExceeded => HostError::DeadlineExceeded,
            HostError::NotExist(s) => HostError::NotExist(s.clone()),
            HostError::Exit(ex) => HostError::Exit(ex.clone()),
            HostError::Other(s) => HostError::Other(s.clone()),
        })
    }

    fn stderr(&self) -> String {
        redact(&self.mu.lock().stderr)
    }

    fn kill(&self) {
        let _ = self.io_op(Msg::op("kill"));
    }

    fn pid(&self) -> i32 {
        self.mu.lock().pid
    }

    fn lost(&self) -> bool {
        let _ = self.done.recv();
        self.mu.lock().lost
    }

    fn reference(&self) -> Option<String> {
        Some(self.ref_str())
    }

    fn reaped(&self) -> bool {
        CProc::reaped(self)
    }
}

/// Client-side RPC implementation of [`RepoOps`] (Go `hostd.rpcOps`).
#[derive(Clone)]
pub struct RpcOps {
    h: Host,
}

impl RpcOps {
    fn do_raw(&self, name: &str, args: Box<RawValue>) -> HostResult<Vec<Box<RawValue>>> {
        let ctx = Ctx::background().with_timeout(Duration::from_secs(30 * 60));
        let r = self.h.call_msg(
            &ctx,
            Msg {
                op: "repo".into(),
                kind: name.into(),
                args: Some(args),
                ..Default::default()
            },
        )?;
        match r.res_str() {
            Some(s) if !s.is_empty() && s.trim() != "null" => {
                serde_json::from_str::<Vec<Box<RawValue>>>(s)
                    .map_err(|e| HostError::Other(e.to_string()))
            }
            _ => Ok(Vec::new()),
        }
    }

    fn decode_part<T: DeserializeOwned + Default>(parts: &[Box<RawValue>], idx: usize) -> T {
        parts
            .get(idx)
            .and_then(|raw| gojson::unmarshal(raw.get()).ok())
            .unwrap_or_default()
    }
}

impl RepoOps for RpcOps {
    fn git(&self, dir: &str, env: &[String], args: &[String]) -> HostResult<String> {
        let mut arr: Vec<serde_json::Value> = Vec::with_capacity(args.len() + 2);
        arr.push(serde_json::Value::String(dir.into()));
        if env.is_empty() {
            arr.push(serde_json::Value::Null);
        } else {
            arr.push(serde_json::Value::Array(
                env.iter()
                    .map(|s| serde_json::Value::String(s.clone()))
                    .collect(),
            ));
        }
        for a in args {
            arr.push(serde_json::Value::String(a.clone()));
        }
        let parts = self.do_raw("Git", gojson::marshal_raw(&arr))?;
        Ok(Self::decode_part(&parts, 0))
    }

    fn root(&self, dir: &str) -> String {
        self.do_raw("Root", gojson::marshal_raw(&[dir]))
            .map(|p| Self::decode_part(&p, 0))
            .unwrap_or_default()
    }

    fn top(&self, dir: &str) -> HostResult<String> {
        let parts = self.do_raw("Top", gojson::marshal_raw(&[dir]))?;
        Ok(Self::decode_part(&parts, 0))
    }

    fn branch(&self, dir: &str) -> HostResult<String> {
        let parts = self.do_raw("Branch", gojson::marshal_raw(&[dir]))?;
        Ok(Self::decode_part(&parts, 0))
    }

    fn upstream_ref(&self, dir: &str) -> String {
        self.do_raw("UpstreamRef", gojson::marshal_raw(&[dir]))
            .map(|p| Self::decode_part(&p, 0))
            .unwrap_or_default()
    }

    fn add_worktree(&self, dir: &str, home: &str, name: &str, base: &str) -> HostResult<Added> {
        let parts = self.do_raw("AddWorktree", gojson::marshal_raw(&[dir, home, name, base]))?;
        Ok(Self::decode_part(&parts, 0))
    }

    fn bases(&self, dir: &str) -> HostResult<Bases> {
        let parts = self.do_raw("Bases", gojson::marshal_raw(&[dir]))?;
        Ok(Self::decode_part(&parts, 0))
    }

    fn setup_worktree(&self, input: SetupIn) -> SetupOut {
        match self.do_raw("SetupWorktree", gojson::marshal_raw(&[input])) {
            Ok(parts) => Self::decode_part(&parts, 0),
            Err(e) => SetupOut {
                err: e.to_string(),
                ..Default::default()
            },
        }
    }

    fn leftovers(&self, w: Worktree) -> HostResult<String> {
        let parts = self.do_raw("Leftovers", gojson::marshal_raw(&[w]))?;
        Ok(Self::decode_part(&parts, 0))
    }

    fn conflicts(&self, w: Worktree) -> HostResult<Vec<String>> {
        let parts = self.do_raw("Conflicts", gojson::marshal_raw(&[w]))?;
        let out: Option<Vec<String>> = Self::decode_part(&parts, 0);
        Ok(out.unwrap_or_default())
    }

    fn remove_worktree(&self, w: Worktree) -> HostResult<()> {
        let _ = self.do_raw("RemoveWorktree", gojson::marshal_raw(&[w]))?;
        Ok(())
    }

    fn checkpoint(&self, dir: &str, git_ref: &str) -> HostResult<String> {
        let parts = self.do_raw("Checkpoint", gojson::marshal_raw(&[dir, git_ref]))?;
        Ok(Self::decode_part(&parts, 0))
    }

    fn restore(&self, dir: &str, sha: &str) -> HostResult<()> {
        let _ = self.do_raw("Restore", gojson::marshal_raw(&[dir, sha]))?;
        Ok(())
    }

    fn drop_checkpoints(&self, dir: &str, id: &str) {
        let _ = self.do_raw("DropCheckpoints", gojson::marshal_raw(&[dir, id]));
    }

    fn changes(&self, dir: &str, checkpoints: &[String], max: i64) -> HostResult<Patch> {
        let parts = self.do_raw("Changes", gojson::marshal_raw(&(dir, checkpoints, max)))?;
        Ok(Self::decode_part(&parts, 0))
    }

    fn show(&self, top: &str, spec: &str) -> HostResult<String> {
        let parts = self.do_raw("Show", gojson::marshal_raw(&[top, spec]))?;
        Ok(Self::decode_part(&parts, 0))
    }

    fn work(&self, input: WorkIn) -> WorkOut {
        match self.do_raw("Work", gojson::marshal_raw(&[input])) {
            Ok(parts) => Self::decode_part(&parts, 0),
            Err(e) => WorkOut {
                files: Vec::new(),
                err: format!("could not check: {e}"),
                ..Default::default()
            },
        }
    }

    fn hash_edits(&self, cwd: &str, paths: &[String]) -> BTreeMap<String, String> {
        self.do_raw("HashEdits", gojson::marshal_raw(&(cwd, paths)))
            .map(|p| {
                let m: Option<BTreeMap<String, String>> = Self::decode_part(&p, 0);
                m.unwrap_or_default()
            })
            .unwrap_or_default()
    }

    fn files(&self, dir: &str) -> Vec<String> {
        self.do_raw("Files", gojson::marshal_raw(&[dir]))
            .map(|p| {
                let v: Option<Vec<String>> = Self::decode_part(&p, 0);
                v.unwrap_or_default()
            })
            .unwrap_or_default()
    }

    fn policy(&self, dir: &str) -> HostResult<(String, Vec<u8>)> {
        let parts = self.do_raw("Policy", gojson::marshal_raw(&[dir]))?;
        let root: String = Self::decode_part(&parts, 0);
        let b64_opt: Option<String> = Self::decode_part(&parts, 1);
        let data = match b64_opt {
            Some(s) if !s.is_empty() => STANDARD
                .decode(s.as_bytes())
                .map_err(|e| HostError::Other(e.to_string()))?,
            _ => Vec::new(),
        };
        Ok((root, data))
    }

    fn bundle_file(&self, dir: &str, refs: &[String]) -> HostResult<String> {
        let parts = self.do_raw("BundleFile", gojson::marshal_raw(&(dir, refs)))?;
        Ok(Self::decode_part(&parts, 0))
    }

    fn fetch_bundle_file(&self, dir: &str, path: &str, refspecs: &[String]) -> HostResult<()> {
        let _ = self.do_raw("FetchBundleFile", gojson::marshal_raw(&(dir, path, refspecs)))?;
        Ok(())
    }
}

fn heartbeat(c: Arc<Client>, every: Duration) {
    let tick = crossbeam_channel::tick(every);
    loop {
        select! {
            recv(c.done) -> _ => return,
            recv(tick) -> _ => {
                let ctx = Ctx::background().with_timeout(every);
                if c.call_void(&ctx, Msg::op("ping")).is_err() {
                    c.transport.close();
                    return;
                }
            }
        }
    }
}

fn new_key() -> String {
    let mut b = [0u8; 12];
    rand::rng().fill_bytes(&mut b);
    hex::encode(b)
}

/// Re-export `proto::split_ref` at crate root alongside `Host`.
pub fn split_ref(r: &str) -> (String, String) {
    proto::split_ref(r)
}
