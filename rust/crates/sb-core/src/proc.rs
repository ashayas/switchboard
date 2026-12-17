//! Port of proc.go: an agent's running process and its JSON-RPC plumbing.

use crate::agent::Agent;
use crate::signal::Signal;
use crate::traits::{HostProc, HostSpec, HostState};
use crate::types::{Entry, EntryKind};
use crossbeam_channel::{bounded, select, Receiver, Sender};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// Go `rpcMsg`. Raw fields keep the exact bytes, like `json.RawMessage`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RpcMsg {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProcError {
    #[error("the process exited")]
    Exited,
    #[error("{0}: the process exited")]
    CallExited(String),
    #[error("{0}: {1}")]
    Rpc(String, String),
    #[error("{0}: no answer after {1:?}")]
    Timeout(String, Duration),
}

#[derive(Default)]
pub struct RpcState {
    pub next_id: i64,
    pub waits: HashMap<String, Sender<RpcMsg>>,
}

/// Go `proc`.
pub struct Proc {
    pub hp: OnceLock<Arc<dyn HostProc>>,
    pub done: Signal,
    pub lost: AtomicBool,
    pub reaped: AtomicBool,
    pub on: String,
    pub ready: Signal,
    pub muted: AtomicBool,
    /// Go `dmu` + `deferred`.
    pub deferred: Mutex<Vec<Vec<u8>>>,
    /// Go `rmu` + `nextID` + `waits`.
    pub rpc: Mutex<RpcState>,
    pub rpc_tag: AtomicBool,
}

impl Proc {
    pub fn new(on: &str) -> Proc {
        Proc {
            hp: OnceLock::new(),
            done: Signal::new(),
            lost: AtomicBool::new(false),
            reaped: AtomicBool::new(false),
            on: on.to_string(),
            ready: Signal::new(),
            muted: AtomicBool::new(false),
            deferred: Mutex::new(Vec::new()),
            rpc: Mutex::new(RpcState::default()),
            rpc_tag: AtomicBool::new(false),
        }
    }

    /// A proc wrapping an already-started host process (tests, adopt).
    pub fn with_host(on: &str, hp: Arc<dyn HostProc>) -> Proc {
        let p = Proc::new(on);
        let _ = p.hp.set(hp);
        p.ready.close();
        p
    }

    pub fn stderr(&self) -> String {
        self.hp.get().map(|h| h.stderr()).unwrap_or_default()
    }

    /// Go `writeJSON`.
    pub fn write_json<T: Serialize + ?Sized>(&self, v: &T) -> anyhow::Result<()> {
        let b = crate::gojson::marshal(v)?;
        self.write_raw(b)
    }

    fn write_raw(&self, mut b: Vec<u8>) -> anyhow::Result<()> {
        if self.muted.load(Ordering::SeqCst) {
            self.deferred.lock().push(b);
            return Ok(());
        }
        let (ready, done) = (self.ready.rx(), self.done.rx());
        if !self.ready.is_closed() {
            select! {
                recv(ready) -> _ => {},
                recv(done) -> _ => return Err(ProcError::Exited.into()),
            }
        }
        let Some(hp) = self.hp.get() else { return Err(ProcError::Exited.into()) };
        b.push(b'\n');
        Ok(hp.write(&b)?)
    }

    pub fn close_input(&self) {
        if let Some(hp) = self.hp.get() {
            let _ = hp.close_input();
        }
    }

    /// Go `stop`: close stdin, kill after 3s if still running.
    pub fn stop(self: &Arc<Self>) {
        self.close_input();
        let p = self.clone();
        std::thread::spawn(move || {
            if !p.done.wait_timeout(Duration::from_secs(3)) {
                if let Some(hp) = p.hp.get() {
                    hp.kill();
                }
            }
        });
    }

    fn envelope(&self, mut m: serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
        if self.rpc_tag.load(Ordering::SeqCst) {
            m.insert("jsonrpc".into(), Value::String("2.0".into()));
        }
        m
    }

    /// Go `call`. `connected` reports whether this proc's host is connected (time
    /// only counts while it is, like Go's `connectedFor`).
    pub fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        connected: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> anyhow::Result<Option<Box<RawValue>>> {
        let (tx, rx) = bounded::<RpcMsg>(1);
        let id = {
            let mut r = self.rpc.lock();
            r.next_id += 1;
            let id = r.next_id;
            r.waits.insert(id.to_string(), tx);
            id
        };
        let mut m = serde_json::Map::new();
        m.insert("id".into(), Value::from(id));
        m.insert("method".into(), Value::String(method.into()));
        m.insert("params".into(), params);
        self.write_json(&Value::Object(self.envelope(m)))?;
        let timer = connected_for(!self.on.is_empty(), timeout, self.done.rx(), connected);
        let done = self.done.rx();
        select! {
            recv(rx) -> m => match m {
                Ok(m) => {
                    if let Some(e) = m.error {
                        return Err(ProcError::Rpc(method.into(), e.message).into());
                    }
                    Ok(m.result)
                }
                Err(_) => Err(ProcError::CallExited(method.into()).into()),
            },
            recv(done) -> _ => Err(ProcError::CallExited(method.into()).into()),
            recv(timer) -> _ => Err(ProcError::Timeout(method.into(), timeout).into()),
        }
    }

    pub fn notify(&self, method: &str, params: Value) -> anyhow::Result<()> {
        let mut m = serde_json::Map::new();
        m.insert("method".into(), Value::String(method.into()));
        m.insert("params".into(), params);
        self.write_json(&Value::Object(self.envelope(m)))
    }

    pub fn reply(&self, id: &RawValue, result: Value) -> anyhow::Result<()> {
        let mut m = serde_json::Map::new();
        m.insert("id".into(), serde_json::from_str(id.get())?);
        m.insert("result".into(), result);
        self.write_json(&Value::Object(self.envelope(m)))
    }

    pub fn reply_error(&self, id: &RawValue, msg: &str) -> anyhow::Result<()> {
        let mut m = serde_json::Map::new();
        m.insert("id".into(), serde_json::from_str(id.get())?);
        m.insert("error".into(), serde_json::to_value(RpcError { code: -32601, message: msg.into() })?);
        self.write_json(&Value::Object(self.envelope(m)))
    }

    /// Go `route`: deliver replies to waiting calls. Returns (msg, isRequestOrNotification).
    pub fn route(&self, line: &[u8]) -> (RpcMsg, bool) {
        let Ok(m) = serde_json::from_slice::<RpcMsg>(line) else {
            return (RpcMsg::default(), false);
        };
        if m.method.is_empty() {
            if let Some(id) = &m.id {
                let mut key = id.get().to_string();
                if let Ok(Value::String(s)) = serde_json::from_str::<Value>(&key) {
                    key = s;
                }
                let ch = self.rpc.lock().waits.remove(&key);
                if let Some(ch) = ch {
                    let _ = ch.send(m.clone());
                }
                return (m, false);
            }
        }
        let is = !m.method.is_empty();
        (m, is)
    }

    /// Go `unansweredReplies`.
    pub fn unanswered_replies(&self, answered: &std::collections::HashSet<String>) -> Vec<Vec<u8>> {
        let list = std::mem::take(&mut *self.deferred.lock());
        list.into_iter()
            .filter(|b| {
                let id = reply_id(b);
                !id.is_empty() && !answered.contains(&id)
            })
            .collect()
    }
}

/// Go `connectedFor`: fires after `d` of plain time (local) or of time during which
/// `connected()` held (remote, sampled every 250ms). Stops early when `stop` closes.
pub fn connected_for(
    remote: bool,
    d: Duration,
    stop: Receiver<()>,
    connected: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Receiver<()> {
    let (tx, rx) = bounded(1);
    std::thread::spawn(move || {
        if !remote {
            if let Err(crossbeam_channel::RecvTimeoutError::Timeout) = stop.recv_timeout(d) {
                let _ = tx.send(());
            }
            return;
        }
        let step = Duration::from_millis(250);
        let mut spent = Duration::ZERO;
        while spent < d {
            match stop.recv_timeout(step) {
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                _ => return,
            }
            if connected() {
                spent += step;
            }
        }
        let _ = tx.send(());
    });
    rx
}

/// Go `replyID`.
pub fn reply_id(b: &[u8]) -> String {
    let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(b) else { return String::new() };
    if m.get("type").and_then(Value::as_str) == Some("control_response") {
        return m
            .get("response")
            .and_then(|r| r.get("request_id"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
    }
    if let Some(id) = m.get("id") {
        if m.get("method").map_or(true, Value::is_null) {
            return String::from_utf8(crate::gojson::marshal(id).unwrap_or_default()).unwrap_or_default();
        }
    }
    String::new()
}

/// Go `startProc`.
pub fn start_proc(
    a: &Arc<Agent>,
    bin: &str,
    args: &[String],
    on_line: Arc<dyn Fn(&Arc<Proc>, &[u8]) + Send + Sync>,
) -> anyhow::Result<Arc<Proc>> {
    let hub = a.hub().ok_or_else(|| anyhow::anyhow!("no hub"))?;
    let m = a.mu.lock().meta.clone();
    let hh = hub.hosts();
    let h = hh.host_for(&m.host).ok_or_else(|| anyhow::anyhow!("{}: host unreachable", m.host))?;
    if !h.is_local() && hub.quitting.load(Ordering::SeqCst) {
        return Err(crate::hub::HubError::Quitting.into());
    }
    let p = Arc::new(Proc::new(&m.host));
    let mut argv = vec![bin.to_string()];
    argv.extend(args.iter().cloned());
    let low = !Arc::ptr_eq(a, &hub.dispatcher) && hub.settings().low_on(&m.host);
    let note = hub.mcp().map(|x| x.token(a)).unwrap_or_default();
    let spec = HostSpec { argv, dir: m.cwd.clone(), env: hh.session_env(&m), low, key: m.id.clone(), note };
    let (pw, aw) = (Arc::downgrade(&p), Arc::downgrade(a));
    let hp = h
        .start(
            spec,
            Box::new(move |line: &[u8]| {
                let (Some(p), Some(a)) = (pw.upgrade(), aw.upgrade()) else { return };
                // Go marks a gap in the output with a nil line; sb-hosts passes an empty one.
                if line.is_empty() {
                    gap_note(&a);
                } else {
                    on_line(&p, line);
                }
            }),
        )
        .map_err(|e| anyhow::anyhow!("start {bin}: {e}"))?;
    let _ = p.hp.set(hp.clone());
    p.ready.close();
    if let Some(r) = hh.proc_ref(&hp) {
        a.mu.lock().meta.host_proc = r;
        let hub2 = hub.clone();
        std::thread::spawn(move || hub2.save());
    }
    let (p2, a2, hh2) = (p.clone(), a.clone(), hh.clone());
    std::thread::spawn(move || {
        let _ = hp.done().recv();
        let err = hp.err().map(|e| e.to_string());
        p2.lost.store(hp.lost(), Ordering::SeqCst);
        p2.reaped.store(hh2.proc_reaped(&hp), Ordering::SeqCst);
        p2.done.close();
        a2.exited(&p2, err);
    });
    Ok(p)
}

/// Go `gapNote` (adopt.go).
pub fn gap_note(a: &Arc<Agent>) {
    a.event(|inner| {
        inner.add_entry(Entry { kind: EntryKind::Note, text: "Earlier output is not available.".into(), ..Default::default() });
        true
    });
}

/// Whether `on` counts as connected, via the installed hosts hub.
pub fn host_connected(a: &Arc<Agent>, on: &str) -> bool {
    on.is_empty() || a.hub().map_or(true, |h| h.hosts().host_state(on) == HostState::Connected)
}
