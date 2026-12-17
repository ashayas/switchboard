//! The tool server: a loopback HTTP endpoint speaking MCP's JSON-RPC, one
//! secret token per launch (mcp.go `mcpServer`, `startMCP`, `serve`, `dispatch`).
//!
//! Each session launch gets a fresh 32-hex-digit token in its URL
//! `http://127.0.0.1:<port>/mcp/<token>`; the dispatcher has its own token.
//! A token names who is calling, so it is the only auth. The URL travels in a
//! temporary `--mcp-config` file, removed on the first request that uses it.

use crate::gojson;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Largest request body accepted (Go `http.MaxBytesReader(..., 4<<20)`).
pub const MAX_BODY: usize = 4 << 20;

/// A session handle the server can key tokens by (pointer identity, as Go's
/// `map[*Agent]string`).
pub trait SessionKey: Clone + Send + Sync + 'static {
    fn key(&self) -> usize;
}

impl<T: Send + Sync + 'static> SessionKey for Arc<T> {
    fn key(&self) -> usize {
        Arc::as_ptr(self) as *const () as usize
    }
}

/// What the tool server needs from remote hosts (sb-hosts `Host` methods:
/// Relay, TempFile, WriteFile, Remove, Info).
pub trait RemoteHosts: Send + Sync {
    /// Forwards `port` on this machine to a loopback port on host `on`.
    fn relay(&self, on: &str, port: u16) -> anyhow::Result<u16>;
    /// Creates an empty temp file on `on` and returns its path.
    fn temp_file(&self, on: &str, prefix: &str) -> anyhow::Result<String>;
    fn write_file(&self, on: &str, path: &str, data: &[u8], mode: u32) -> anyhow::Result<()>;
    fn remove(&self, on: &str, path: &str) -> anyhow::Result<()>;
    /// Remote host OS (Go `hostOS`), empty if unknown.
    fn os(&self, _on: &str) -> String {
        String::new()
    }
}

/// Bridges a lookup of `sb_hosts::Host` into [`RemoteHosts`], using Go's
/// timeouts (20s for relay/info, 30s for remote file operations).
pub struct SbHosts<F> {
    get: F,
}

impl<F> SbHosts<F>
where
    F: Fn(&str) -> Option<Arc<dyn sb_hosts::Host>> + Send + Sync,
{
    pub fn new(get: F) -> Self {
        Self { get }
    }

    fn host(&self, on: &str) -> anyhow::Result<Arc<dyn sb_hosts::Host>> {
        (self.get)(on).ok_or_else(|| anyhow::anyhow!("host {on} unreachable"))
    }
}

impl<F> RemoteHosts for SbHosts<F>
where
    F: Fn(&str) -> Option<Arc<dyn sb_hosts::Host>> + Send + Sync,
{
    fn relay(&self, on: &str, port: u16) -> anyhow::Result<u16> {
        let ctx = sb_hosts::Ctx::background().with_timeout(Duration::from_secs(20));
        Ok(self.host(on)?.relay(&ctx, port)?)
    }
    fn temp_file(&self, on: &str, prefix: &str) -> anyhow::Result<String> {
        let ctx = sb_hosts::Ctx::background().with_timeout(Duration::from_secs(30));
        Ok(self.host(on)?.temp_file(&ctx, prefix)?)
    }
    fn write_file(&self, on: &str, path: &str, data: &[u8], mode: u32) -> anyhow::Result<()> {
        let ctx = sb_hosts::Ctx::background().with_timeout(Duration::from_secs(30));
        Ok(self.host(on)?.write_file(&ctx, path, data, mode)?)
    }
    fn remove(&self, on: &str, path: &str) -> anyhow::Result<()> {
        let ctx = sb_hosts::Ctx::background().with_timeout(Duration::from_secs(30));
        Ok(self.host(on)?.remove(&ctx, path)?)
    }
    fn os(&self, on: &str) -> String {
        let Ok(h) = self.host(on) else { return String::new() };
        let ctx = sb_hosts::Ctx::background().with_timeout(Duration::from_secs(20));
        h.info(&ctx).map(|i| i.os).unwrap_or_default()
    }
}

/// The request a tool call runs in (Go passes the HTTP request's context).
#[derive(Clone, Default)]
pub struct CallCtx {
    /// Set by a script-started call: the script that is starting sessions.
    pub parent: Option<String>,
    /// Set by a script-started call: a reason the user must approve.
    pub script_why: Option<String>,
    /// Closed when the caller gives up (Go `ctx.Done()`).
    pub cancel: Option<Arc<sb_core::signal::Signal>>,
}

impl CallCtx {
    pub fn to_start_ctx(&self) -> sb_core::start_guard::StartCtx {
        sb_core::start_guard::StartCtx {
            parent: self.parent.clone().unwrap_or_default(),
            script_why: self.script_why.clone().unwrap_or_default(),
            cancel: self.cancel.clone(),
        }
    }
}

/// What a `tools/call` returns: content blocks, or an error shown to the model
/// as `isError` text.
pub type ToolResult = Result<Vec<Value>, String>;

/// A text content block.
pub fn text_content(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

/// Answers `tools/list` and `tools/call` for a caller. `session` is `None` for
/// the dispatcher.
pub trait Handler<S>: Send + Sync {
    fn tools_list(&self, session: Option<&S>) -> Vec<Value>;
    fn call_tool(&self, ctx: &CallCtx, session: Option<&S>, name: &str, args: Map<String, Value>) -> ToolResult;
}

struct Inner<S> {
    disp: String,
    tokens: HashMap<String, S>,
    by_agent: HashMap<usize, String>,
    files: HashMap<String, PathBuf>,
    remote: HashMap<String, (String, String)>,
}

/// The token table and request handling, independent of the socket.
pub struct McpServer<S: SessionKey> {
    base: String,
    inner: Mutex<Inner<S>>,
    handler: Mutex<Option<Arc<dyn Handler<S>>>>,
    hosts: Mutex<Option<Arc<dyn RemoteHosts>>>,
}

/// Go `newToken`: 16 random bytes as hex.
pub fn new_token() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::getrandom(&mut b);
    hex::encode(b)
}

/// An HTTP response from [`McpServer::serve`].
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub content_type: Option<&'static str>,
    pub body: Vec<u8>,
}

impl Response {
    fn empty(status: u16) -> Self {
        Response { status, content_type: None, body: Vec::new() }
    }
    fn text(status: u16, body: &str) -> Self {
        Response { status, content_type: Some("text/plain; charset=utf-8"), body: body.as_bytes().to_vec() }
    }
    /// The body as JSON, for tests.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

/// Go `writeMCPConfig`: the `--mcp-config` file content for a URL.
pub fn mcp_config(url: &str) -> String {
    gojson::marshal_value(&json!({"mcpServers": {"switchboard": {"type": "http", "url": url}}}))
}

/// Go `writeMCPConfig`: writes the config to a fresh 0600 temp file.
pub fn write_mcp_config(url: &str) -> io::Result<PathBuf> {
    let mut f = tempfile::Builder::new().prefix("switchboard-mcp-").suffix(".json").tempfile()?;
    f.write_all(mcp_config(url).as_bytes())?;
    let (_, path) = f.keep().map_err(|e| e.error)?;
    Ok(path)
}

impl<S: SessionKey> McpServer<S> {
    /// A server whose URLs start with `base` (e.g. `http://127.0.0.1:1234/mcp/`).
    pub fn new(base: &str, disp: &str) -> Self {
        McpServer {
            base: base.to_string(),
            inner: Mutex::new(Inner {
                disp: disp.to_string(),
                tokens: HashMap::new(),
                by_agent: HashMap::new(),
                files: HashMap::new(),
                remote: HashMap::new(),
            }),
            handler: Mutex::new(None),
            hosts: Mutex::new(None),
        }
    }

    pub fn set_handler(&self, h: Arc<dyn Handler<S>>) {
        *self.handler.lock() = Some(h);
    }

    pub fn set_hosts(&self, h: Arc<dyn RemoteHosts>) {
        *self.hosts.lock() = Some(h);
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Go `mcpPort`.
    pub fn port(&self) -> u16 {
        port_of(&self.base).unwrap_or(0)
    }

    /// Go `sessionURL`: the session's current URL, minting a token if it has none.
    pub fn session_url(&self, a: &S) -> String {
        let mut m = self.inner.lock();
        let tok = match m.by_agent.get(&a.key()) {
            Some(t) => t.clone(),
            None => {
                let t = new_token();
                m.by_agent.insert(a.key(), t.clone());
                m.tokens.insert(t.clone(), a.clone());
                t
            }
        };
        format!("{}{}", self.base, tok)
    }

    /// Go `launchURL`: a fresh token for a launch; the previous one stops working.
    /// `None` is the dispatcher.
    pub fn launch_url(&self, a: Option<&S>) -> String {
        let mut m = self.inner.lock();
        let tok = new_token();
        match a {
            None => {
                let old = std::mem::replace(&mut m.disp, tok.clone());
                self.drop_file(&mut m, &old);
            }
            Some(a) => {
                if let Some(old) = m.by_agent.get(&a.key()).cloned() {
                    m.tokens.remove(&old);
                    self.drop_file(&mut m, &old);
                }
                m.by_agent.insert(a.key(), tok.clone());
                m.tokens.insert(tok.clone(), a.clone());
            }
        }
        format!("{}{}", self.base, tok)
    }

    /// Go `Hub.mcpToken` (without the dispatcher check, which the caller makes).
    pub fn token_of(&self, a: &S) -> String {
        self.inner.lock().by_agent.get(&a.key()).cloned().unwrap_or_default()
    }

    /// Go `Hub.keepToken`: re-adopts a token saved before a restart, so a
    /// running agent process keeps reaching its server.
    pub fn keep_token(&self, a: &S, tok: &str) {
        if tok.len() != 32 {
            return;
        }
        let mut m = self.inner.lock();
        if let Some(old) = m.by_agent.get(&a.key()).cloned() {
            if old != tok {
                m.tokens.remove(&old);
            }
        }
        m.by_agent.insert(a.key(), tok.to_string());
        m.tokens.insert(tok.to_string(), a.clone());
    }

    /// Go `forget`: drops a session's token and its config file.
    pub fn forget(&self, a: &S) {
        let mut m = self.inner.lock();
        if let Some(tok) = m.by_agent.remove(&a.key()) {
            m.tokens.remove(&tok);
            self.drop_file(&mut m, &tok);
        }
    }

    fn drop_file(&self, m: &mut Inner<S>, tok: &str) {
        if let Some(p) = m.files.remove(tok) {
            let _ = std::fs::remove_file(p);
        }
        if let Some((on, path)) = m.remote.remove(tok) {
            if let Some(h) = self.hosts.lock().clone() {
                std::thread::spawn(move || {
                    let _ = h.remove(&on, &path);
                });
            }
        }
    }

    /// Go `scope`: who a request path belongs to. `Some(None)` is the
    /// dispatcher. The first request on a token removes its config file.
    pub fn scope(&self, path: &str) -> Option<Option<S>> {
        let tok = path.strip_prefix("/mcp/")?;
        if tok.is_empty() {
            return None;
        }
        let mut m = self.inner.lock();
        if tok == m.disp {
            self.drop_file(&mut m, tok);
            return Some(None);
        }
        let a = m.tokens.get(tok).cloned()?;
        self.drop_file(&mut m, tok);
        Some(Some(a))
    }

    /// Go `configArgs`: writes the config file for `url` and returns
    /// `--mcp-config <path>`, or nothing when the file cannot be written.
    pub fn config_args(&self, url: &str) -> Vec<String> {
        let path = match write_mcp_config(url) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("write the tool server config: {e}");
                return Vec::new();
            }
        };
        if let Some(tok) = url.strip_prefix(&self.base) {
            self.inner.lock().files.insert(tok.to_string(), path.clone());
        }
        vec!["--mcp-config".into(), path.to_string_lossy().into_owned()]
    }

    /// Go `relayed`: the URL as seen from host `on`, through a port relay.
    pub fn relayed(&self, on: &str, url: &str) -> String {
        let Some(port) = port_of(&self.base) else { return String::new() };
        let Some(h) = self.hosts.lock().clone() else { return String::new() };
        match h.relay(on, port) {
            Ok(rport) => {
                let local = host_of(&self.base).unwrap_or_default();
                url.replacen(&local, &format!("127.0.0.1:{rport}"), 1)
            }
            Err(e) => {
                eprintln!("tool server for {on}: {e}");
                String::new()
            }
        }
    }

    /// Go `remoteConfigArgs`: writes the config file on host `on`.
    pub fn remote_config_args(&self, on: &str, url: &str) -> Vec<String> {
        let Some(h) = self.hosts.lock().clone() else { return Vec::new() };
        let cfg = mcp_config(url);
        let res = h.temp_file(on, "switchboard-mcp-").and_then(|p| h.write_file(on, &p, cfg.as_bytes(), 0o600).map(|_| p));
        let path = match res {
            Ok(p) => p,
            Err(e) => {
                eprintln!("write the tool server config on {on}: {e}");
                return Vec::new();
            }
        };
        let tok = url.rsplit('/').next().unwrap_or_default().to_string();
        self.inner.lock().remote.insert(tok, (on.to_string(), path.clone()));
        vec!["--mcp-config".into(), path]
    }

    /// Go `serve`: one HTTP request.
    pub fn serve(&self, method: &str, path: &str, body: &[u8]) -> Response {
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let Some(session) = self.scope(path) else {
            return Response::text(404, "404 page not found\n");
        };
        if method != "POST" {
            return Response::empty(405);
        }
        if body.len() > MAX_BODY {
            return Response::text(400, "bad request\n");
        }
        let Some(req) = parse_request(body) else {
            return Response::text(400, "bad request\n");
        };
        let Some(id) = req.id else {
            return Response::empty(202);
        };
        let handler = self.handler.lock().clone();
        let out = dispatch(handler.as_deref(), &CallCtx::default(), session.as_ref(), &req.method, req.params.as_deref());
        let id = gojson::compact_raw(&id);
        let resp = match out {
            Err(msg) => format!(
                "{{\"error\":{},\"id\":{id},\"jsonrpc\":\"2.0\"}}\n",
                gojson::marshal_value(&json!({"code": -32601, "message": msg}))
            ),
            Ok(result) => format!("{{\"id\":{id},\"jsonrpc\":\"2.0\",\"result\":{}}}\n", gojson::marshal_value(&result)),
        };
        Response { status: 200, content_type: Some("application/json"), body: resp.into_bytes() }
    }
}

/// A JSON-RPC request, as Go's `rpcReq` decodes it.
struct RpcReq {
    /// The raw id, or `None` for a notification.
    id: Option<String>,
    method: String,
    params: Option<String>,
}

/// Decodes the first JSON value of the body the way `json.Decoder.Decode`
/// into `rpcReq` does: field names match case-insensitively, an exact match wins.
fn parse_request(body: &[u8]) -> Option<RpcReq> {
    let mut it = serde_json::Deserializer::from_slice(body).into_iter::<HashMap<String, Box<serde_json::value::RawValue>>>();
    let fields = match it.next()? {
        Ok(f) => f,
        Err(_) => return None,
    };
    let get = |name: &str| -> Option<&str> {
        if let Some(v) = fields.get(name) {
            return Some(v.get());
        }
        fields.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.get())
    };
    let method = match get("method") {
        None => String::new(),
        Some(raw) if raw == "null" => String::new(),
        Some(raw) => serde_json::from_str::<String>(raw).ok()?,
    };
    Some(RpcReq {
        id: get("id").map(str::to_string),
        method,
        params: get("params").map(str::to_string),
    })
}

/// Go `dispatch` up to the tool call itself. Errors become JSON-RPC errors.
fn dispatch<S>(handler: Option<&dyn Handler<S>>, ctx: &CallCtx, session: Option<&S>, method: &str, params: Option<&str>) -> Result<Value, String> {
    match method {
        "initialize" => {
            let pv = params
                .and_then(|p| serde_json::from_str::<Value>(p).ok())
                .and_then(|v| v.get("protocolVersion").and_then(|x| x.as_str()).map(str::to_string))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "2025-06-18".to_string());
            Ok(json!({
                "protocolVersion": pv,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "switchboard", "version": "0.1"},
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            let tools = handler.map(|h| h.tools_list(session)).unwrap_or_default();
            Ok(json!({"tools": tools}))
        }
        "tools/call" => {
            let (name, args) = call_params(params)?;
            let res = match handler {
                Some(h) => h.call_tool(ctx, session, &name, args),
                None => Err(format!("unknown tool {name}")),
            };
            Ok(match res {
                Ok(content) => json!({"content": content}),
                Err(msg) => json!({"content": [text_content(&msg)], "isError": true}),
            })
        }
        _ => Err(format!("method {method} not found")),
    }
}

/// Decodes `tools/call` params like Go's anonymous struct
/// `{Name string; Arguments map[string]any}`.
fn call_params(params: Option<&str>) -> Result<(String, Map<String, Value>), String> {
    let raw = params.unwrap_or("");
    let v: Value = serde_json::from_str(raw).map_err(|_| {
        if raw.trim().is_empty() {
            "unexpected end of JSON input".to_string()
        } else {
            "invalid character in JSON input".to_string()
        }
    })?;
    let obj = match v {
        Value::Object(o) => o,
        Value::Null => Map::new(),
        other => return Err(format!("json: cannot unmarshal {} into Go value of type struct {{ Name string \"json:\\\"name\\\"\"; Arguments map[string]interface {{}} \"json:\\\"arguments\\\"\" }}", go_kind(&other))),
    };
    let field = |name: &str| obj.get(name).or_else(|| obj.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v));
    let name = match field("name") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => return Err(format!("json: cannot unmarshal {} into Go struct field .name of type string", go_kind(other))),
    };
    let args = match field("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(other) => {
            return Err(format!("json: cannot unmarshal {} into Go struct field .arguments of type map[string]interface {{}}", go_kind(other)))
        }
    };
    Ok((name, args))
}

fn go_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn host_of(base: &str) -> Option<String> {
    let rest = base.split_once("://")?.1;
    Some(rest.split('/').next()?.to_string())
}

fn port_of(base: &str) -> Option<u16> {
    host_of(base)?.rsplit_once(':')?.1.parse().ok()
}

/// A running listener (Go `startMCP`).
pub struct Listener<S: SessionKey> {
    pub server: Arc<McpServer<S>>,
}

impl<S: SessionKey> Listener<S> {
    /// Listens on a free loopback port and serves on background threads.
    pub fn start() -> io::Result<Self> {
        let l = TcpListener::bind("127.0.0.1:0")?;
        let addr = l.local_addr()?;
        let server = Arc::new(McpServer::new(&format!("http://{addr}/mcp/"), &new_token()));
        let srv = server.clone();
        std::thread::Builder::new().name("mcp-accept".into()).spawn(move || {
            for conn in l.incoming() {
                let Ok(conn) = conn else { continue };
                let srv = srv.clone();
                let _ = std::thread::Builder::new().name("mcp-conn".into()).spawn(move || {
                    let _ = serve_conn(&srv, conn);
                });
            }
        })?;
        Ok(Listener { server })
    }
}

/// Serves HTTP/1.1 requests on one connection until it closes.
fn serve_conn<S: SessionKey>(srv: &McpServer<S>, conn: TcpStream) -> io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(300)))?;
    let mut w = conn.try_clone()?;
    let mut r = BufReader::new(conn);
    loop {
        let mut head = Vec::new();
        loop {
            let n = r.read_until(b'\n', &mut head)?;
            if n == 0 {
                return Ok(());
            }
            if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
                break;
            }
            if head == b"\r\n" || head == b"\n" {
                head.clear();
            }
            if head.len() > 1 << 20 {
                return write_resp(&mut w, &Response::text(431, "request header fields too large\n"), true);
            }
        }
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut req = httparse::Request::new(&mut headers);
        if !matches!(req.parse(&head), Ok(httparse::Status::Complete(_))) {
            return write_resp(&mut w, &Response::text(400, "400 Bad Request\n"), true);
        }
        let method = req.method.unwrap_or("").to_string();
        let path = req.path.unwrap_or("").to_string();
        let http10 = req.version == Some(0);
        let hv = |name: &str| {
            req.headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case(name))
                .map(|h| String::from_utf8_lossy(h.value).trim().to_ascii_lowercase())
        };
        let mut close = http10 || hv("connection").as_deref() == Some("close");
        let chunked = hv("transfer-encoding").is_some_and(|v| v.contains("chunked"));
        let len: usize = hv("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let body = if chunked {
            match read_chunked(&mut r, MAX_BODY + 1)? {
                Some(b) => b,
                None => {
                    close = true;
                    vec![0; MAX_BODY + 1]
                }
            }
        } else if len > MAX_BODY {
            close = true;
            vec![0; MAX_BODY + 1]
        } else {
            let mut b = vec![0; len];
            r.read_exact(&mut b)?;
            b
        };
        let resp = srv.serve(&method, &path, &body);
        write_resp(&mut w, &resp, close)?;
        if close {
            return Ok(());
        }
    }
}

/// Reads a chunked body; `None` when it is longer than `max`.
fn read_chunked<R: BufRead>(r: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    loop {
        let mut line = String::new();
        r.read_line(&mut line)?;
        let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk size"))?;
        if size == 0 {
            // trailers
            loop {
                let mut t = String::new();
                if r.read_line(&mut t)? == 0 || t.trim().is_empty() {
                    break;
                }
            }
            return Ok(Some(out));
        }
        if out.len() + size > max {
            return Ok(None);
        }
        let start = out.len();
        out.resize(start + size, 0);
        r.read_exact(&mut out[start..])?;
        let mut crlf = String::new();
        r.read_line(&mut crlf)?;
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        431 => "Request Header Fields Too Large",
        _ => "",
    }
}

fn write_resp<W: Write>(w: &mut W, resp: &Response, close: bool) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", resp.status, reason(resp.status));
    if let Some(ct) = resp.content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
        if ct.starts_with("text/plain") {
            head.push_str("X-Content-Type-Options: nosniff\r\n");
        }
    }
    head.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
    if close {
        head.push_str("Connection: close\r\n");
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    out.extend_from_slice(&resp.body);
    w.write_all(&out)?;
    w.flush()
}
