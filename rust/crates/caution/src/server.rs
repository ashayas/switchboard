//! Port of the serving half of session.go and client.go: Options, Serve*, the WebSocket
//! handler, resume and the session registry.

use crate::conn::{Conn, NetStream, TlsStream, WsConn};
use crate::http::{self, Request, Response};
use crate::node::Node;
use crate::session::{Adopted, Ev, Init, MountFunc, Session, Shared};
use crate::types::Error;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Write;
use std::net::TcpListener;
#[cfg(unix)]
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Duration;

/// Authorises an upgrade request, returning the session identity.
pub type Authorize = Arc<dyn Fn(&Request) -> Result<Value, String> + Send + Sync>;

/// Serving options (Go `caution.Options`).
#[derive(Clone, Default)]
pub struct Options {
    pub authorize: Option<Authorize>,
    pub allowed_origins: Vec<String>,
    pub tls_cert: String,
    pub tls_key: String,
    pub instance: String,
    /// Zero means 60s.
    pub resume_grace: Duration,
    /// Zero means 32 MiB.
    pub max_drop_bytes: i64,
}

impl Options {
    pub fn authorize_with(mut self, f: impl Fn(&Request) -> Result<Value, String> + Send + Sync + 'static) -> Options {
        self.authorize = Some(Arc::new(f));
        self
    }
}

/// A listening socket for [`serve_listener`].
pub enum Listener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(UnixListener),
}
impl From<TcpListener> for Listener {
    fn from(l: TcpListener) -> Self {
        Listener::Tcp(l)
    }
}
#[cfg(unix)]
impl From<UnixListener> for Listener {
    fn from(l: UnixListener) -> Self {
        Listener::Unix(l)
    }
}

struct RegEntry {
    shared: Arc<Shared>,
    identity: Value,
}

fn registry() -> &'static Mutex<HashMap<String, RegEntry>> {
    static R: OnceLock<Mutex<HashMap<String, RegEntry>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

pub(crate) fn registry_remove(token: &str) {
    if !token.is_empty() {
        registry().lock().unwrap().remove(token);
    }
}

static SESSION_COUNTER: AtomicI64 = AtomicI64::new(0);
static CONN_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_conn_id() -> u64 {
    CONN_COUNTER.fetch_add(1, Ordering::Relaxed)
}

fn rand_token() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("caution: random token");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn new_token(instance: &str) -> String {
    if instance.is_empty() {
        rand_token()
    } else {
        format!("{instance}.{}", rand_token())
    }
}

/// The instance prefix of the `resume` query parameter (Go `ResumeInstance`).
pub fn resume_instance(r: &Request) -> String {
    match r.query("resume").unwrap_or_default().split_once('.') {
        Some((i, _)) => i.to_string(),
        None => String::new(),
    }
}

fn init_log() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let v = std::env::var("CLOG_VERBOSE").unwrap_or_default();
        log::set_max_level(if v.eq_ignore_ascii_case("v") {
            log::LevelFilter::Debug
        } else if v.eq_ignore_ascii_case("vv") {
            log::LevelFilter::Trace
        } else {
            log::LevelFilter::Info
        });
    });
}

fn into_mount(m: impl Fn(&Session) -> Node + Send + Sync + 'static) -> MountFunc {
    Arc::new(m)
}

fn load_tls_config(opts: &Options) -> Result<Option<Arc<rustls::ServerConfig>>, Error> {
    if opts.tls_cert.is_empty() && opts.tls_key.is_empty() {
        return Ok(None);
    }
    if opts.tls_cert.is_empty() || opts.tls_key.is_empty() {
        return Err(Error::Tls("both tls_cert and tls_key must be set".into()));
    }
    let cert_pem = std::fs::read(&opts.tls_cert)
        .map_err(|e| Error::Tls(format!("read cert {}: {e}", opts.tls_cert)))?;
    let key_pem = std::fs::read(&opts.tls_key)
        .map_err(|e| Error::Tls(format!("read key {}: {e}", opts.tls_key)))?;
    let certs: Vec<_> = rustls_pemfile::certs(&mut &cert_pem[..])
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| Error::Tls(format!("parse cert {}: {e}", opts.tls_cert)))?;
    if certs.is_empty() {
        return Err(Error::Tls(format!("no PEM certificates found in {}", opts.tls_cert)));
    }
    let key = rustls_pemfile::private_key(&mut &key_pem[..])
        .map_err(|e| Error::Tls(format!("parse key {}: {e}", opts.tls_key)))?
        .ok_or_else(|| Error::Tls(format!("no PEM private key found in {}", opts.tls_key)))?;

    #[allow(deprecated)]
    let provider = {
        let _ = rustls::crypto::ring::default_provider().install_default();
        Arc::new(rustls::crypto::ring::default_provider())
    };
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(format!("protocol versions: {e}")))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| Error::Tls(format!("invalid cert/key: {e}")))?;
    Ok(Some(Arc::new(cfg)))
}

fn accept_loop(l: Listener, tls: Option<Arc<rustls::ServerConfig>>, route: http::ConnHandler) -> Result<(), Error> {
    match l {
        Listener::Tcp(l) => loop {
            let (s, _) = l.accept()?;
            let _ = s.set_nodelay(true);
            let route = route.clone();
            let tls = tls.clone();
            let _ = std::thread::Builder::new().name("caution-http".into()).spawn(move || {
                let stream = match tls {
                    Some(cfg) => match TlsStream::accept(s, cfg) {
                        Ok(ts) => NetStream::Tls(ts),
                        Err(e) => {
                            log::debug!("caution: TLS handshake failed: {e}");
                            return;
                        }
                    },
                    None => NetStream::Tcp(s),
                };
                http::serve_conn(stream, route);
            });
        },
        #[cfg(unix)]
        Listener::Unix(l) => {
            if tls.is_some() {
                return Err(Error::Other(
                    "caution: TLS over a unix socket is unsupported (the filesystem is the access control)".into(),
                ));
            }
            loop {
                let (s, _) = l.accept()?;
                let route = route.clone();
                let _ = std::thread::Builder::new()
                    .name("caution-http".into())
                    .spawn(move || http::serve_conn(NetStream::Unix(s), route));
            }
        }
    }
}

fn default_route(mount: MountFunc, opts: Arc<Options>) -> http::ConnHandler {
    Arc::new(move |req: Request, stream: &mut NetStream, leftover: Vec<u8>| {
        if req.path == "/ws" {
            ws_handler(&mount, &opts, req, stream, leftover);
            return Ok(None);
        }
        let mut w = Response::new();
        if crate::assets::font_served(&req.path) {
            crate::assets::font_handler(&req, &mut w);
        } else {
            http::serve_default(&req, &mut w);
        }
        Ok(Some(w))
    })
}

/// Serves on `addr` with default options (Go `Serve`). Blocks.
pub fn serve(addr: &str, mount: impl Fn(&Session) -> Node + Send + Sync + 'static) -> Result<(), Error> {
    serve_opts(addr, mount, Options::default())
}

/// Serves on `addr` (`host:port` or `unix:/path`) (Go `ServeOpts`). Blocks.
pub fn serve_opts(addr: &str, mount: impl Fn(&Session) -> Node + Send + Sync + 'static, opts: Options) -> Result<(), Error> {
    init_log();
    if let Some(path) = addr.strip_prefix("unix:") {
        if !opts.tls_cert.is_empty() || !opts.tls_key.is_empty() {
            return Err(Error::Other(
                "caution: TLS over a unix socket is unsupported (the filesystem is the access control)".into(),
            ));
        }
        #[cfg(unix)]
        {
            // a stale socket file from a previous run blocks Listen
            let _ = std::fs::remove_file(path);
            let l = UnixListener::bind(path)?;
            log::info!("caution: listening on unix socket {path}");
            return serve_listener(l, mount, opts);
        }
        #[cfg(not(unix))]
        return Err(Error::Other("caution: unix sockets are unsupported on this platform".into()));
    }
    let tls = load_tls_config(&opts)?;
    let l = TcpListener::bind(addr)?;
    log::info!("caution: listening on {addr}");
    let route = default_route(into_mount(mount), Arc::new(opts));
    accept_loop(Listener::Tcp(l), tls, route)
}

/// Serves on an open listener (Go `ServeListener`): `/ws`, `/fonts/*`, then the default mux.
pub fn serve_listener(l: impl Into<Listener>, mount: impl Fn(&Session) -> Node + Send + Sync + 'static, opts: Options) -> Result<(), Error> {
    init_log();
    let l = l.into();
    #[cfg(unix)]
    if matches!(l, Listener::Unix(_)) && (!opts.tls_cert.is_empty() || !opts.tls_key.is_empty()) {
        return Err(Error::Other(
            "caution: TLS over a unix socket is unsupported (the filesystem is the access control)".into(),
        ));
    }
    let tls = load_tls_config(&opts)?;
    let route = default_route(into_mount(mount), Arc::new(opts));
    accept_loop(l, tls, route)
}

/// Go `Handler(mount, opts)`: a self-contained handler for `/`, `/app.js`, `/term.wasm`,
/// `/fonts/{hash}` and `/ws`. Returns a mux plus a WebSocket router; use it with
/// [`serve_handler`].
pub fn handler(mount: impl Fn(&Session) -> Node + Send + Sync + 'static, opts: Options) -> AppHandler {
    let mut mux = http::Mux::new();
    mux.handle_func("/", crate::assets::host_page);
    mux.handle_func("/app.js", crate::assets::web_asset);
    mux.handle_func("/term.wasm", crate::assets::web_asset);
    mux.handle_func("/fonts/{hash}", crate::assets::font_handler);
    AppHandler { mux, mount: into_mount(mount), opts: Arc::new(opts) }
}

/// The result of [`handler`].
#[derive(Clone)]
pub struct AppHandler {
    pub mux: http::Mux,
    mount: MountFunc,
    opts: Arc<Options>,
}

/// Serves an [`AppHandler`] on a listener, without touching the default mux.
pub fn serve_handler(l: impl Into<Listener>, h: AppHandler) -> Result<(), Error> {
    init_log();
    let l = l.into();
    #[cfg(unix)]
    if matches!(l, Listener::Unix(_)) && (!h.opts.tls_cert.is_empty() || !h.opts.tls_key.is_empty()) {
        return Err(Error::Other(
            "caution: TLS over a unix socket is unsupported (the filesystem is the access control)".into(),
        ));
    }
    let tls = load_tls_config(&h.opts)?;
    let h = Arc::new(h);
    let route: http::ConnHandler = Arc::new(move |req: Request, stream: &mut NetStream, leftover: Vec<u8>| {
        if req.path == "/ws" {
            ws_handler(&h.mount, &h.opts, req, stream, leftover);
            return Ok(None);
        }
        let mut w = Response::new();
        h.mux.serve(&req, &mut w);
        Ok(Some(w))
    });
    accept_loop(l, tls, route)
}

/// gorilla's default `checkSameOrigin`, or the allow-list.
fn origin_ok(allowed: &[String], r: &Request) -> bool {
    let origin = r.header("Origin").unwrap_or("");
    if allowed.is_empty() {
        if origin.is_empty() {
            return true;
        }
        let host = origin.split_once("://").map_or("", |(_, rest)| rest.split('/').next().unwrap_or(""));
        return host.eq_ignore_ascii_case(r.host());
    }
    if allowed.iter().any(|a| a == "*") {
        return true;
    }
    origin.is_empty() || allowed.iter().any(|a| a == origin)
}

fn upgrade(r: &Request, stream: &mut NetStream, leftover: Vec<u8>) -> Option<WsConn> {
    let has_token = |h: &str, tok: &str| {
        r.header(h).is_some_and(|v| v.split(',').any(|p| p.trim().eq_ignore_ascii_case(tok)))
    };
    let bad = |stream: &mut NetStream, msg: &str| {
        let mut w = Response::new();
        w.error(msg, 400);
        w.set_header("Sec-Websocket-Version", "13");
        let _ = http::write_response(stream, &w);
    };
    if !has_token("Connection", "upgrade") || !has_token("Upgrade", "websocket") || r.method != "GET" {
        bad(stream, "Bad Request");
        return None;
    }
    if r.header("Sec-WebSocket-Version") != Some("13") {
        bad(stream, "Bad Request");
        return None;
    }
    let key = r.header("Sec-WebSocket-Key")?;
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).ok()?;
    stream.flush().ok()?;
    WsConn::new(stream.try_clone().ok()?, leftover).ok()
}

fn query_f64(r: &Request, k: &str) -> f64 {
    r.query(k).and_then(|v| v.parse().ok()).unwrap_or(0.0)
}

fn query_system(r: &Request) -> Option<Value> {
    if !r.has_query("scheme") {
        return None;
    }
    Some(serde_json::json!({"rm": r.query("rm").as_deref() == Some("1"), "scheme": r.query("scheme").unwrap_or_default()}))
}

fn ws_handler(mount: &MountFunc, opts: &Options, r: Request, stream: &mut NetStream, leftover: Vec<u8>) {
    let grace = if opts.resume_grace.is_zero() { Duration::from_secs(60) } else { opts.resume_grace };
    let max_drop = if opts.max_drop_bytes == 0 { crate::filedrop::DEFAULT_MAX_DROP_BYTES } else { opts.max_drop_bytes };
    if !origin_ok(&opts.allowed_origins, &r) {
        let mut w = Response::new();
        w.error("Forbidden", 403);
        let _ = http::write_response(stream, &w);
        return;
    }
    let mut identity = Value::Null;
    if let Some(auth) = &opts.authorize {
        match auth(&r) {
            Ok(id) => identity = id,
            Err(e) => {
                log::info!("caution: connection rejected ({}): {}", r.remote_addr, e);
                // a browser can't see the status of a failed upgrade
                if let Some(c) = upgrade(&r, stream, leftover) {
                    let _ = c.write_message(&crate::gojson::encode_line(&serde_json::json!({"t": "denied"})));
                    c.close();
                }
                return;
            }
        }
    }
    let Some(conn) = upgrade(&r, stream, leftover) else {
        log::info!("caution: upgrade failed");
        return;
    };
    let conn: Arc<dyn Conn> = Arc::new(conn);
    let (vw, vh, dpr) = (query_f64(&r, "vw"), query_f64(&r, "vh"), query_f64(&r, "dpr"));
    let system = query_system(&r);
    let mut a = Adopted { conn, id: next_conn_id(), vw, vh, dpr, seq: -1, system: system.clone() };
    match try_resume(&r, &identity, a) {
        Ok(()) => return,
        Err(back) => a = back,
    }
    let init = Init {
        sid: SESSION_COUNTER.fetch_add(1, Ordering::SeqCst) + 1,
        token: new_token(&opts.instance),
        grace,
        max_drop_bytes: max_drop,
        vw,
        vh,
        dpr,
        identity,
        request: Some(Arc::new(r.clone())),
        system,
    };
    log::info!("caution: session {} connected ({})", init.sid, r.remote_addr);
    start_session(mount.clone(), a, init);
}

pub(crate) fn start_session(mount: MountFunc, a: Adopted, init: Init) -> crate::SessionHandle {
    start_session_joined(mount, a, init).0
}

pub(crate) fn start_session_joined(
    mount: MountFunc,
    a: Adopted,
    init: Init,
) -> (crate::SessionHandle, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let shared = Shared::new(tx);
    if !init.token.is_empty() {
        registry()
            .lock()
            .unwrap()
            .insert(init.token.clone(), RegEntry { shared: shared.clone(), identity: init.identity.clone() });
    }
    let sh = shared.clone();
    let join = std::thread::Builder::new()
        .name(format!("caution-session-{}", init.sid))
        .spawn(move || Session::run(sh, rx, mount, a, init))
        .expect("caution: spawn session thread");
    (crate::SessionHandle(shared), join)
}

fn try_resume(r: &Request, identity: &Value, mut a: Adopted) -> Result<(), Adopted> {
    let token = r.query("resume").unwrap_or_default();
    let reg = registry().lock().unwrap();
    let Some(e) = reg.get(&token) else { return Err(a) };
    if e.identity != *identity {
        log::info!("caution: session resume denied - identity mismatch");
        return Err(a);
    }
    if let Some(n) = r.query("seq").and_then(|s| s.parse::<i64>().ok()) {
        a.seq = n;
    }
    if e.shared.done.load(Ordering::SeqCst) {
        return Err(a);
    }
    match e.shared.tx.send(Ev::Adopt(a)) {
        Ok(()) => Ok(()),
        Err(mpsc::SendError(Ev::Adopt(a))) => Err(a),
        Err(_) => unreachable!(),
    }
}

/// Runs a new session over an already-open connection (native mode and tests).
/// `query` holds the connect parameters (`vw=…&vh=…&dpr=…&scheme=…&rm=…`).
pub fn serve_conn(
    conn: Box<dyn Conn>,
    mount: impl Fn(&Session) -> Node + Send + Sync + 'static,
    opts: &Options,
    query: &str,
) -> crate::SessionHandle {
    serve_conn_joined(conn, mount, opts, query).0
}

pub(crate) fn serve_conn_joined(
    conn: Box<dyn Conn>,
    mount: impl Fn(&Session) -> Node + Send + Sync + 'static,
    opts: &Options,
    query: &str,
) -> (crate::SessionHandle, std::thread::JoinHandle<()>) {
    init_log();
    let r = Request { raw_query: query.to_string(), path: "/ws".into(), ..Default::default() };
    let conn: Arc<dyn Conn> = Arc::from(conn);
    let (vw, vh, dpr) = (query_f64(&r, "vw"), query_f64(&r, "vh"), query_f64(&r, "dpr"));
    let system = query_system(&r);
    let a = Adopted { conn, id: next_conn_id(), vw, vh, dpr, seq: -1, system: system.clone() };
    let init = Init {
        sid: SESSION_COUNTER.fetch_add(1, Ordering::SeqCst) + 1,
        token: new_token(&opts.instance),
        grace: if opts.resume_grace.is_zero() { Duration::from_secs(60) } else { opts.resume_grace },
        max_drop_bytes: if opts.max_drop_bytes == 0 { crate::filedrop::DEFAULT_MAX_DROP_BYTES } else { opts.max_drop_bytes },
        vw,
        vh,
        dpr,
        identity: Value::Null,
        request: None,
        system,
    };
    start_session_joined(into_mount(mount), a, init)
}
