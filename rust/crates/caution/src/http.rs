//! A small synchronous HTTP/1.1 server with Go `net/http` default-mux semantics: the parts
//! of net/http that caution and Switchboard use.

use crate::conn::NetStream;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const STATUS_OK: u16 = 200;
pub const STATUS_SWITCHING_PROTOCOLS: u16 = 101;
pub const STATUS_MOVED_PERMANENTLY: u16 = 301;
pub const STATUS_FOUND: u16 = 302;
pub const STATUS_SEE_OTHER: u16 = 303;
pub const STATUS_NOT_MODIFIED: u16 = 304;
pub const STATUS_BAD_REQUEST: u16 = 400;
pub const STATUS_UNAUTHORIZED: u16 = 401;
pub const STATUS_FORBIDDEN: u16 = 403;
pub const STATUS_NOT_FOUND: u16 = 404;
pub const STATUS_METHOD_NOT_ALLOWED: u16 = 405;
pub const STATUS_INTERNAL_SERVER_ERROR: u16 = 500;

/// An incoming request (stand-in for `*http.Request`).
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub raw_query: String,
    pub headers: Vec<(String, String)>,
    pub remote_addr: String,
    pub tls: bool,
    pub body: Vec<u8>,
}

impl Request {
    /// The first value of query parameter `k`, decoded (`None` when missing).
    pub fn query(&self, k: &str) -> Option<String> {
        parse_query(&self.raw_query).into_iter().find(|(key, _)| key == k).map(|(_, v)| v)
    }
    /// Go `URL.Query().Has`.
    pub fn has_query(&self, k: &str) -> bool {
        self.query(k).is_some()
    }
    /// Case-insensitive header lookup (first value).
    pub fn header(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|(h, _)| h.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
    pub fn host(&self) -> &str {
        self.header("Host").unwrap_or("")
    }
    /// The named cookie from the `Cookie` headers.
    pub fn cookie(&self, name: &str) -> Option<Cookie> {
        for (h, v) in &self.headers {
            if !h.eq_ignore_ascii_case("Cookie") {
                continue;
            }
            for part in v.split(';') {
                let part = part.trim();
                if let Some((n, val)) = part.split_once('=') {
                    if n == name {
                        let val = val.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(val);
                        return Some(Cookie { name: n.into(), value: val.into(), ..Default::default() });
                    }
                }
            }
        }
        None
    }
}

pub(crate) fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (unescape(k), unescape(v))
        })
        .collect()
}

/// A buffered response (stand-in for `http.ResponseWriter`).
#[derive(Debug, Default)]
pub struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    pub fn new() -> Response {
        Response { status: 200, ..Default::default() }
    }
    pub fn set_status(&mut self, code: u16) {
        self.status = code;
    }
    pub fn status(&self) -> u16 {
        if self.status == 0 {
            200
        } else {
            self.status
        }
    }
    pub fn set_header(&mut self, k: &str, v: &str) {
        self.headers.retain(|(h, _)| !h.eq_ignore_ascii_case(k));
        self.headers.push((k.to_string(), v.to_string()));
    }
    pub fn add_header(&mut self, k: &str, v: &str) {
        self.headers.push((k.to_string(), v.to_string()));
    }
    pub fn header(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|(h, _)| h.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }
    pub fn write(&mut self, b: &[u8]) {
        self.body.extend_from_slice(b);
    }
    pub fn body(&self) -> &[u8] {
        &self.body
    }
    /// Go `http.SetCookie`.
    pub fn set_cookie(&mut self, c: &Cookie) {
        let v = c.to_header_string();
        if !v.is_empty() {
            self.add_header("Set-Cookie", &v);
        }
    }
    /// Go `http.Redirect`.
    pub fn redirect(&mut self, url: &str, code: u16) {
        self.set_header("Location", url);
        self.set_header("Content-Type", "text/html; charset=utf-8");
        self.status = code;
        self.body = format!("<a href=\"{}\">{}</a>.\n\n", html_escape(url), status_text(code)).into_bytes();
    }
    /// Go `http.Error`.
    pub fn error(&mut self, msg: &str, code: u16) {
        self.headers.retain(|(h, _)| !h.eq_ignore_ascii_case("Content-Length"));
        self.set_header("Content-Type", "text/plain; charset=utf-8");
        self.set_header("X-Content-Type-Options", "nosniff");
        self.status = code;
        self.body = format!("{msg}\n").into_bytes();
    }
    /// Go `http.NotFound`.
    pub fn not_found(&mut self) {
        self.error("404 page not found", 404);
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&#34;").replace('\'', "&#39;")
}

pub(crate) fn status_text(code: u16) -> &'static str {
    match code {
        101 => "Switching Protocols",
        200 => "OK",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SameSite {
    #[default]
    Default,
    Lax,
    Strict,
    None,
}

/// Go `http.Cookie` (the fields Switchboard uses).
#[derive(Clone, Debug, Default)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub path: String,
    pub domain: String,
    pub expires: Option<SystemTime>,
    /// Go semantics: 0 = unset, < 0 = `Max-Age=0` (delete now), > 0 = seconds.
    pub max_age: i32,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
}

fn valid_cookie_name(n: &str) -> bool {
    !n.is_empty()
        && n.bytes().all(|c| c > 0x20 && c < 0x7f && !b"()<>@,;:\\\"/[]?={} \t".contains(&c))
}

impl Cookie {
    /// Go `Cookie.String()`: the Set-Cookie header value, or `""` for an invalid name.
    pub fn to_header_string(&self) -> String {
        if !valid_cookie_name(&self.name) {
            return String::new();
        }
        let v: String = self.value.chars().filter(|&c| c > ' ' && c < '\x7f' && c != '"' && c != ';' && c != '\\').collect();
        let v = if v.contains(' ') || v.contains(',') { format!("\"{v}\"") } else { v };
        let mut s = format!("{}={}", self.name, v);
        if !self.path.is_empty() {
            s += &format!("; Path={}", self.path);
        }
        if !self.domain.is_empty() {
            s += &format!("; Domain={}", self.domain.trim_start_matches('.'));
        }
        if let Some(t) = self.expires {
            if let Ok(d) = t.duration_since(UNIX_EPOCH) {
                {
                    s += &format!("; Expires={}", http_date(d.as_secs()));
                }
            }
        }
        if self.max_age > 0 {
            s += &format!("; Max-Age={}", self.max_age);
        } else if self.max_age < 0 {
            s += "; Max-Age=0";
        }
        if self.http_only {
            s += "; HttpOnly";
        }
        if self.secure {
            s += "; Secure";
        }
        match self.same_site {
            SameSite::Default => {}
            SameSite::None => s += "; SameSite=None",
            SameSite::Lax => s += "; SameSite=Lax",
            SameSite::Strict => s += "; SameSite=Strict",
        }
        s
    }
}

/// RFC 1123 GMT date, as Go's `http.TimeFormat`.
pub(crate) fn http_date(secs: u64) -> String {
    let days = secs / 86400;
    let rem = secs % 86400;
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days % 7) as usize];
    // civil from days (Howard Hinnant)
    let z = days as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(mo - 1) as usize];
    format!("{wd}, {d:02} {mon} {y} {h:02}:{m:02}:{s:02} GMT")
}

pub(crate) fn content_type_for(p: &std::path::Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// A request handler (stand-in for `http.Handler`).
pub type Handler = Arc<dyn Fn(&Request, &mut Response) + Send + Sync>;

/// Go `ServeMux` pattern matching: a trailing `/` matches the subtree; longest wins.
#[derive(Default, Clone)]
pub struct Mux {
    routes: HashMap<String, Handler>,
}

impl Mux {
    pub fn new() -> Mux {
        Mux::default()
    }
    pub fn handle(&mut self, pattern: &str, h: Handler) {
        if self.routes.contains_key(pattern) {
            panic!("http: multiple registrations for {pattern}");
        }
        self.routes.insert(pattern.to_string(), h);
    }
    pub fn handle_func(&mut self, pattern: &str, f: impl Fn(&Request, &mut Response) + Send + Sync + 'static) {
        self.handle(pattern, Arc::new(f));
    }
    pub fn lookup(&self, path: &str) -> Option<Handler> {
        let mut best: Option<(&str, &Handler)> = None;
        for (p, h) in &self.routes {
            // Go 1.22 wildcard patterns like /fonts/{hash} match a single trailing segment
            let hit = if let Some(prefix) = p.strip_suffix("{hash}") {
                path.strip_prefix(prefix).is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
            } else if p.ends_with('/') {
                path.starts_with(p.as_str())
            } else {
                path == p
            };
            if hit && best.is_none_or(|(b, _)| p.len() > b.len()) {
                best = Some((p, h));
            }
        }
        best.map(|(_, h)| h.clone())
    }
    pub fn serve(&self, r: &Request, w: &mut Response) {
        match self.lookup(&r.path) {
            Some(h) => h(r, w),
            None => w.not_found(),
        }
    }
}

fn default_mux() -> &'static RwLock<Mux> {
    static M: OnceLock<RwLock<Mux>> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// Registers on the default mux (Go `http.Handle`).
pub fn handle(pattern: &str, h: Handler) {
    default_mux().write().unwrap().handle(pattern, h);
}
/// Registers on the default mux (Go `http.HandleFunc`).
pub fn handle_func(pattern: &str, f: impl Fn(&Request, &mut Response) + Send + Sync + 'static) {
    handle(pattern, Arc::new(f));
}
/// Serves `r` from the default mux (Go `http.DefaultServeMux.ServeHTTP`).
pub fn serve_default(r: &Request, w: &mut Response) {
    let h = default_mux().read().unwrap().lookup(&r.path);
    match h {
        Some(h) => h(r, w),
        None => w.not_found(),
    }
}

/// A raw request handler that may take over the connection.
pub(crate) type ConnHandler = Arc<dyn Fn(Request, &mut NetStream, Vec<u8>) -> io::Result<Option<Response>> + Send + Sync>;

/// Reads requests off `stream` until it closes. `route` returns `None` when it hijacked.
pub(crate) fn serve_conn(stream: NetStream, route: ConnHandler) {
    let remote = stream.peer();
    let is_tls = stream.is_tls();
    let mut write_half = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut rd = BufReader::new(stream);
    loop {
        let mut req = match read_request(&mut rd) {
            Ok(Some(r)) => r,
            _ => {
                write_half.close_tls();
                return;
            }
        };
        req.remote_addr = remote.clone();
        req.tls = is_tls;
        let close = req.header("Connection").is_some_and(|c| c.eq_ignore_ascii_case("close"));
        let is_head = req.method.eq_ignore_ascii_case("HEAD");
        let leftover = rd.buffer().to_vec();
        match route(req, &mut write_half, leftover) {
            Ok(Some(resp)) => {
                if write_response_opts(&mut write_half, &resp, is_head).is_err() || close {
                    write_half.close_tls();
                    return;
                }
            }
            Ok(None) => return, // hijacked
            Err(_) => {
                write_half.close_tls();
                return;
            }
        }
    }
}

fn read_request(rd: &mut BufReader<NetStream>) -> io::Result<Option<Request>> {
    let mut line = String::new();
    if rd.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let mut parts = line.trim_end().splitn(3, ' ');
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let (path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    let mut headers = Vec::new();
    let mut total = 0usize;
    loop {
        let mut h = String::new();
        let n = rd.read_line(&mut h)?;
        total += n;
        if n == 0 || total > 1 << 20 {
            return Ok(None);
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let mut req = Request { method, path: unescape_path(&path), raw_query, headers, ..Default::default() };
    if let Some(len) = req.header("Content-Length").and_then(|v| v.parse::<usize>().ok()) {
        let mut body = vec![0; len.min(32 << 20)];
        rd.read_exact(&mut body)?;
        req.body = body;
    }
    Ok(Some(req))
}

pub(crate) fn unescape_path(p: &str) -> String {
    if p.contains('%') {
        let b = p.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
            out.push(b[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    } else {
        p.to_string()
    }
}

pub(crate) fn write_response(w: &mut NetStream, r: &Response) -> io::Result<()> {
    write_response_opts(w, r, false)
}

pub(crate) fn write_response_opts(w: &mut NetStream, r: &Response, head_only: bool) -> io::Result<()> {
    let code = r.status();
    let mut head = format!("HTTP/1.1 {} {}\r\n", code, status_text(code));
    let mut has_ct = false;
    for (k, v) in &r.headers {
        if k.eq_ignore_ascii_case("Content-Length") {
            continue;
        }
        if k.eq_ignore_ascii_case("Content-Type") {
            has_ct = true;
        }
        head += &format!("{k}: {v}\r\n");
    }
    if !has_ct && !r.body.is_empty() {
        head += "Content-Type: text/plain; charset=utf-8\r\n";
    }
    head += &format!("Date: {}\r\n", http_date(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)));
    if code != 304 {
        head += &format!("Content-Length: {}\r\n", r.body.len());
    }
    head += "\r\n";
    w.write_all(head.as_bytes())?;
    if code != 304 && !head_only {
        w.write_all(&r.body)?;
    }
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mux_matching() {
        let mut m = Mux::new();
        m.handle_func("/", |_, w| w.write(b"root"));
        m.handle_func("/app.js", |_, w| w.write(b"app"));
        m.handle_func("/static/", |_, w| w.write(b"static"));
        let hit = |p: &str| {
            let mut w = Response::new();
            m.serve(&Request { path: p.into(), ..Default::default() }, &mut w);
            String::from_utf8(w.body().to_vec()).unwrap()
        };
        assert_eq!(hit("/app.js"), "app");
        assert_eq!(hit("/static/x.png"), "static");
        assert_eq!(hit("/other"), "root");
    }

    #[test]
    fn cookie_string() {
        let c = Cookie {
            name: "switchboard".into(),
            value: "abc".into(),
            path: "/".into(),
            http_only: true,
            secure: true,
            same_site: SameSite::Strict,
            ..Default::default()
        };
        assert_eq!(c.to_header_string(), "switchboard=abc; Path=/; HttpOnly; Secure; SameSite=Strict");
        assert_eq!(Cookie { name: "bad name".into(), ..Default::default() }.to_header_string(), "");
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    }

    #[test]
    fn query_decoding() {
        let r = Request { raw_query: "a=1&resume=x.y&s=a%20b+c".into(), ..Default::default() };
        assert_eq!(r.query("s").as_deref(), Some("a b c"));
        assert_eq!(r.query("resume").as_deref(), Some("x.y"));
        assert_eq!(r.query("zz"), None);
    }
}
