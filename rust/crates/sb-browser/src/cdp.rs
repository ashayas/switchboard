//! A small synchronous Chrome DevTools Protocol client: one websocket to the browser,
//! flat sessions (Target.attachToTarget flatten=true), one I/O thread.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, unbounded, Receiver, RecvTimeoutError, Sender};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};

#[derive(Debug, thiserror::Error, Clone, PartialEq)]
pub enum CdpError {
    /// A protocol error reply; formats like cdproto.Error.
    #[error("{message} ({code})")]
    Protocol { code: i64, message: String },
    #[error("context deadline exceeded")]
    Timeout,
    #[error("the browser connection is closed")]
    Closed,
}

pub type Listener = Arc<dyn Fn(&str, &Value) + Send + Sync>;

struct Waiter {
    id: u64,
    session: String,
    tx: Sender<(String, Value)>,
}

pub struct Conn {
    out: Sender<String>,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, Sender<Result<Value, CdpError>>>>,
    listeners: Mutex<HashMap<String, Listener>>,
    waiters: Mutex<Vec<Waiter>>,
    closed: AtomicBool,
}

/// A deadline for a group of calls, like a Go context.WithTimeout.
#[derive(Clone, Copy, Debug)]
pub struct Deadline(pub Instant);

impl Deadline {
    pub fn after(d: Duration) -> Self {
        Deadline(Instant::now() + d)
    }
    pub fn left(&self) -> Option<Duration> {
        self.0.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())
    }
}

/// Live subscription to the events of one session; unsubscribes on drop.
pub struct Subscription {
    conn: Arc<Conn>,
    id: u64,
    pub rx: Receiver<(String, Value)>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.conn.waiters.lock().retain(|w| w.id != self.id);
    }
}

impl Conn {
    /// Connects to a browser websocket URL (ws://host:port/devtools/browser/...).
    pub fn connect(ws_url: &str) -> anyhow::Result<Arc<Conn>> {
        let u = url::Url::parse(ws_url)?;
        let host = u.host_str().ok_or_else(|| anyhow::anyhow!("bad devtools url {ws_url}"))?;
        let port = u.port_or_known_default().unwrap_or(80);
        let stream = TcpStream::connect((host, port))?;
        stream.set_nodelay(true).ok();
        let (mut ws, _) = tungstenite::client::client(ws_url, stream).map_err(|e| anyhow::anyhow!("devtools handshake: {e}"))?;
        ws.get_mut().set_read_timeout(Some(Duration::from_millis(2)))?;
        let (tx, rx) = unbounded::<String>();
        let conn = Arc::new(Conn {
            out: tx,
            next: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            listeners: Mutex::new(HashMap::new()),
            waiters: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
        });
        let c = conn.clone();
        std::thread::Builder::new()
            .name("cdp-io".into())
            .spawn(move || c.io(&mut ws, rx))?;
        Ok(conn)
    }

    fn io(&self, ws: &mut WebSocket<TcpStream>, rx: Receiver<String>) {
        loop {
            loop {
                match rx.try_recv() {
                    Ok(m) => {
                        if ws.send(Message::text(m)).is_err() {
                            return self.fail_all();
                        }
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => break,
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        let _ = ws.close(None);
                        let _ = ws.flush();
                        return self.fail_all();
                    }
                }
            }
            if self.closed.load(Ordering::SeqCst) {
                let _ = ws.close(None);
                let _ = ws.flush();
                return self.fail_all();
            }
            match ws.read() {
                Ok(Message::Text(t)) => self.dispatch(t.as_str()),
                Ok(Message::Binary(b)) => {
                    if let Ok(s) = std::str::from_utf8(&b) {
                        self.dispatch(s)
                    }
                }
                Ok(Message::Close(_)) => return self.fail_all(),
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
                {
                    if !rx.is_empty() {
                        continue;
                    }
                    // Wait for something to write, briefly, then go back to reading.
                    if let Ok(m) = rx.recv_timeout(Duration::from_millis(3)) {
                        if ws.send(Message::text(m)).is_err() {
                            return self.fail_all();
                        }
                    }
                }
                Err(_) => return self.fail_all(),
            }
        }
    }

    fn fail_all(&self) {
        self.closed.store(true, Ordering::SeqCst);
        for (_, tx) in self.pending.lock().drain() {
            let _ = tx.send(Err(CdpError::Closed));
        }
        self.waiters.lock().clear();
    }

    fn dispatch(&self, text: &str) {
        let Ok(mut v) = serde_json::from_str::<Value>(text) else { return };
        if let Some(id) = v.get("id").and_then(Value::as_u64) {
            if let Some(tx) = self.pending.lock().remove(&id) {
                let res = if let Some(e) = v.get("error") {
                    Err(CdpError::Protocol {
                        code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
                        message: e.get("message").and_then(Value::as_str).unwrap_or("").to_string(),
                    })
                } else {
                    Ok(v.get_mut("result").map(Value::take).unwrap_or(Value::Null))
                };
                let _ = tx.send(res);
            }
            return;
        }
        let Some(method) = v.get("method").and_then(Value::as_str).map(str::to_string) else { return };
        let session = v.get("sessionId").and_then(Value::as_str).unwrap_or("").to_string();
        let params = v.get_mut("params").map(Value::take).unwrap_or(Value::Null);
        for w in self.waiters.lock().iter() {
            if w.session == session {
                let _ = w.tx.send((method.clone(), params.clone()));
            }
        }
        let l = self.listeners.lock().get(&session).cloned();
        if let Some(l) = l {
            l(&method, &params);
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    /// Sets the function that sees every event of `session` ("" is the browser).
    /// It runs on the I/O thread, so it must not make calls.
    pub fn listen(&self, session: &str, f: Option<Listener>) {
        let mut l = self.listeners.lock();
        match f {
            Some(f) => {
                l.insert(session.to_string(), f);
            }
            None => {
                l.remove(session);
            }
        }
    }

    pub fn subscribe(self: &Arc<Self>, session: &str) -> Subscription {
        let (tx, rx) = unbounded();
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        self.waiters.lock().push(Waiter { id, session: session.to_string(), tx });
        Subscription { conn: self.clone(), id, rx }
    }

    pub fn call(&self, session: &str, method: &str, params: Value, dl: Deadline) -> Result<Value, CdpError> {
        if self.is_closed() {
            return Err(CdpError::Closed);
        }
        let Some(left) = dl.left() else { return Err(CdpError::Timeout) };
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if !session.is_empty() {
            msg["sessionId"] = Value::String(session.to_string());
        }
        let (tx, rx) = bounded(1);
        self.pending.lock().insert(id, tx);
        if self.out.send(msg.to_string()).is_err() {
            self.pending.lock().remove(&id);
            return Err(CdpError::Closed);
        }
        match rx.recv_timeout(left) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => {
                self.pending.lock().remove(&id);
                Err(CdpError::Timeout)
            }
            Err(RecvTimeoutError::Disconnected) => Err(CdpError::Closed),
        }
    }

    /// Sends a command and does not wait for its reply.
    pub fn send(&self, session: &str, method: &str, params: Value) {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if !session.is_empty() {
            msg["sessionId"] = Value::String(session.to_string());
        }
        let _ = self.out.send(msg.to_string());
    }
}

/// chromedp.DefaultExecAllocatorOptions plus the ones browser.go adds.
pub fn chrome_args(profile: &std::path::Path, w: u32, h: u32) -> Vec<String> {
    let mut a: Vec<String> = [
        "no-first-run",
        "no-default-browser-check",
        "headless",
        "hide-scrollbars",
        "mute-audio",
        "disable-background-networking",
        "enable-features=NetworkService,NetworkServiceInProcess",
        "disable-background-timer-throttling",
        "disable-backgrounding-occluded-windows",
        "disable-breakpad",
        "disable-client-side-phishing-detection",
        "disable-default-apps",
        "disable-dev-shm-usage",
        "disable-extensions",
        "disable-features=Translate,BlinkGenPropertyTrees",
        "disable-hang-monitor",
        "disable-ipc-flooding-protection",
        "disable-popup-blocking",
        "disable-prompt-on-repost",
        "disable-renderer-backgrounding",
        "disable-sync",
        "force-color-profile=srgb",
        "metrics-recording-only",
        "safebrowsing-disable-auto-update",
        "enable-automation",
        "password-store=basic",
        "use-mock-keychain",
        "remote-debugging-port=0",
    ]
    .iter()
    .map(|s| format!("--{s}"))
    .collect();
    a.push(format!("--user-data-dir={}", profile.display()));
    a.push(format!("--window-size={w},{h}"));
    a.push("about:blank".into());
    a
}

/// Starts Chrome and waits for its "DevTools listening on ws://..." line.
pub fn launch(bin: &str, args: &[String], timeout: Duration) -> anyhow::Result<(Child, String)> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let stderr = child.stderr.take().expect("piped stderr");
    let (tx, rx) = bounded::<String>(1);
    std::thread::spawn(move || {
        let mut tx = Some(tx);
        let mut tail = String::new();
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            if let Some(tx2) = &tx {
                if let Some(i) = line.find("DevTools listening on ") {
                    let _ = tx2.send(line[i + "DevTools listening on ".len()..].trim().to_string());
                    tx = None;
                } else if tail.len() < 4000 {
                    tail.push_str(&line);
                    tail.push('\n');
                }
            }
            // keep draining so Chrome never blocks on a full pipe
        }
        if let Some(tx) = tx {
            let _ = tx.send(format!("!{tail}"));
        }
    });
    match rx.recv_timeout(timeout) {
        Ok(s) if !s.starts_with('!') => Ok((child, s)),
        Ok(tail) => {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("chrome failed to start:\n{}", tail.trim_start_matches('!'))
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("websocket url timeout reached")
        }
    }
}
