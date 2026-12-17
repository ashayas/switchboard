//! Port of assets.go: embedded terminal assets, the host page and app fonts.

use crate::http::{Request, Response};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

fn font_store() -> &'static Mutex<HashMap<String, Arc<Vec<u8>>>> {
    static S: OnceLock<Mutex<HashMap<String, Arc<Vec<u8>>>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

pub fn bundle_hash() -> &'static str {
    caution_web::bundle_hash()
}

pub(crate) fn font_key(data: Vec<u8>) -> String {
    let key: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    font_store().lock().unwrap().entry(key.clone()).or_insert_with(|| Arc::new(data));
    key
}

pub(crate) fn font_bytes(key: &str) -> Option<Arc<Vec<u8>>> {
    font_store().lock().unwrap().get(key).cloned()
}

pub(crate) fn font_served(path: &str) -> bool {
    path.strip_prefix("/fonts/").is_some_and(|k| font_bytes(k).is_some())
}

fn font_type(d: &[u8]) -> &'static str {
    if d.starts_with(b"wOF2") {
        "font/woff2"
    } else if d.starts_with(b"wOFF") {
        "font/woff"
    } else if d.starts_with(b"OTTO") {
        "font/otf"
    } else if d.starts_with(b"ttcf") {
        "font/collection"
    } else {
        "font/ttf"
    }
}

pub(crate) fn font_handler(r: &Request, w: &mut Response) {
    match font_bytes(r.path.trim_start_matches("/fonts/")) {
        None => w.not_found(),
        Some(d) => {
            w.set_header("Content-Type", font_type(&d));
            w.set_header("Cache-Control", "public, max-age=31536000, immutable");
            w.write(&d);
        }
    }
}

/// Serves `/app.js` and `/term.wasm` from caution-web (Go `appHandler` / `wasmHandler`).
pub(crate) fn web_asset(r: &Request, w: &mut Response) {
    let resp = caution_web::assets().serve(caution_web::AssetRequest {
        path: &r.path,
        query: &r.raw_query,
        accept_encoding: r.header("Accept-Encoding").unwrap_or(""),
        if_none_match: r.header("If-None-Match").unwrap_or(""),
    });
    match resp {
        None => w.not_found(),
        Some(a) => {
            w.set_status(a.status);
            for (k, v) in a.headers {
                w.set_header(k, &v);
            }
            w.write(&a.body);
        }
    }
}

/// Writes the host page for `/` (via `caution_web::assets()`) and 404 for anything else (Go `HostPage`).
pub fn host_page(r: &Request, w: &mut Response) {
    if r.path != "/" {
        w.not_found();
        return;
    }
    web_asset(r, w);
}

/// Registers `/` and the terminal assets on the default mux.
pub fn serve_client() {
    serve_host_page();
    serve_terminal();
}
/// Registers `/app.js` and `/term.wasm`.
pub fn serve_terminal() {
    crate::http::handle_func("/app.js", web_asset);
    serve_wasm();
}
pub fn serve_wasm() {
    crate::http::handle_func("/term.wasm", web_asset);
}
pub fn serve_host_page() {
    crate::http::handle_func("/", host_page);
}

/// Serves files under `dir` at `prefix` (Go `ServeAssets` with `http.FileServer`).
pub fn serve_assets(prefix: &str, dir: impl Into<std::path::PathBuf>) {
    let dir: std::path::PathBuf = dir.into();
    let pre = prefix.to_string();
    crate::http::handle_func(prefix, move |r, w| {
        let rel = r.path.strip_prefix(pre.as_str()).unwrap_or("");
        if rel.split('/').any(|seg| seg == "..") {
            w.error("invalid URL path", 400);
            return;
        }
        let p = dir.join(rel.trim_start_matches('/'));
        match std::fs::read(&p) {
            Ok(b) => {
                w.set_header("Content-Type", crate::http::content_type_for(&p));
                w.write(&b);
            }
            Err(_) => w.not_found(),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Request, Response};
    use crate::server::{handler, serve_handler, Options};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    fn get(mux: &crate::http::Mux, target: &str, headers: &[(&str, &str)]) -> Response {
        let (path, raw_query) = target.split_once('?').unwrap_or((target, ""));
        let r = Request {
            method: "GET".into(),
            path: path.into(),
            raw_query: raw_query.into(),
            headers: headers.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect(),
            ..Default::default()
        };
        let mut w = Response::new();
        mux.serve(&r, &mut w);
        w
    }

    #[test]
    fn wasm_encoding() {
        let h = handler(|_| crate::panel(), Options::default());

        let w = get(&h.mux, "/term.wasm", &[("Accept-Encoding", "gzip, deflate, br")]);
        assert_eq!(w.status(), 200);
        assert_eq!(w.header("Content-Encoding"), Some("gzip"));
        assert_eq!(w.header("Content-Type"), Some("application/wasm"));
        assert_eq!(w.header("Vary"), Some("Accept-Encoding"));
        assert_eq!(w.body(), caution_web::TERM_WASM_GZIP);

        let w = get(&h.mux, "/term.wasm", &[]);
        assert_eq!(w.status(), 200);
        assert_eq!(w.header("Content-Encoding"), None);
        assert_eq!(w.header("Content-Type"), Some("application/wasm"));
        assert!(w.body().starts_with(b"\0asm"), "identity body lacks wasm magic");
        assert!(w.body().len() > caution_web::TERM_WASM_GZIP.len());
    }

    #[test]
    fn asset_cache_and_host_page() {
        let hash = bundle_hash();
        assert!(!hash.is_empty(), "bundle_hash must be populated");

        let h = handler(|_| crate::panel(), Options::default());

        let root = get(&h.mux, "/", &[]);
        assert_eq!(root.status(), 200);
        assert_eq!(root.header("Content-Type"), Some("text/html; charset=utf-8"));
        assert_eq!(root.header("Cache-Control"), Some("no-cache"));
        let html = std::str::from_utf8(root.body()).unwrap();
        assert!(html.contains(&format!("/app.js?v={hash}")), "host page missing versioned app.js: {html}");

        // non-root path hits `/` catch-all in mux and must 404
        let missing = get(&h.mux, "/nope", &[]);
        assert_eq!(missing.status(), 404);

        for p in ["/app.js", "/term.wasm"] {
            let w = get(&h.mux, &format!("{p}?v={hash}"), &[]);
            assert_eq!(w.status(), 200);
            assert_eq!(w.header("Cache-Control"), Some("public, max-age=31536000, immutable"));

            let w = get(&h.mux, &format!("{p}?v=stale"), &[]);
            assert_eq!(w.status(), 200);
            assert_eq!(w.header("Cache-Control"), Some("no-cache"));
            let etag = w.header("ETag").expect("ETag header").to_string();

            let w = get(&h.mux, p, &[("If-None-Match", &etag)]);
            assert_eq!(w.status(), 304);
            assert!(w.body().is_empty());
        }
    }

    #[test]
    fn http_head_omits_body_and_fonts_served() {
        let data = b"wOF2 font bytes for http_head_omits_body_and_fonts_served".to_vec();
        let key = font_key(data.clone());
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let h = handler(|_| crate::panel(), Options::default());
        std::thread::spawn(move || {
            let _ = serve_handler(l, h);
        });

        // HEAD /app.js returns Content-Length > 0 and empty body
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.write_all(b"HEAD /app.js HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).unwrap();
        let text = String::from_utf8_lossy(&resp);
        let (head, body) = text.split_once("\r\n\r\n").expect("HTTP separator");
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(head.contains(&format!("Content-Length: {}", caution_web::APP_JS.len())), "{head}");
        assert!(body.is_empty(), "HEAD must not send body, got {} bytes", body.len());

        // GET /fonts/{key} returns woff2 font
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let req = format!("GET /fonts/{key} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).unwrap();
        let sep = resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&resp[..sep]);
        let body = &resp[sep + 4..];
        assert!(head.contains("Content-Type: font/woff2"), "{head}");
        assert!(head.contains("Cache-Control: public, max-age=31536000, immutable"), "{head}");
        assert_eq!(body, data.as_slice());
    }
}
