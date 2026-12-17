//! Integration tests for TLS (HTTPS + WSS) serving in `caution::serve_opts`,
//! `caution::serve_listener`, and `caution::serve_handler`.

use caution::*;
use rcgen::{CertificateParams, KeyPair, SanType};
use rustls::pki_types::{CertificateDer, ServerName};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tungstenite::Message;

struct CertFiles {
    _dir: tempfile::TempDir,
    cert_path: PathBuf,
    key_path: PathBuf,
    cert_der: Vec<u8>,
}

fn make_cert() -> CertFiles {
    let dir = tempfile::tempdir().unwrap();
    let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let mut params = CertificateParams::default();
    params
        .subject_alt_names
        .push(SanType::DnsName("localhost".try_into().unwrap()));
    params
        .subject_alt_names
        .push(SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    let cert = params.self_signed(&key).unwrap();
    let cert_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key.serialize_pem()).unwrap();
    CertFiles {
        _dir: dir,
        cert_path,
        key_path,
        cert_der: cert.der().to_vec(),
    }
}

fn tls_client_config(cert_der: &[u8]) -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(cert_der.to_vec()))
        .expect("add self-signed cert");
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

fn tls_connect(
    addr: SocketAddr,
    cert_der: &[u8],
) -> rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    let cfg = tls_client_config(cert_der);
    let server_name = ServerName::try_from("localhost").unwrap();
    let conn = rustls::ClientConnection::new(cfg, server_name).unwrap();
    let tcp = TcpStream::connect(addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    tcp.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut stream = rustls::StreamOwned::new(conn, tcp);
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock).unwrap();
    }
    stream
}

fn https_get(addr: SocketAddr, cert_der: &[u8], path: &str) -> (String, Vec<u8>, Vec<u8>) {
    let mut s = tls_connect(addr, cert_der);
    let peer_der = s
        .conn
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| c.as_ref().to_vec())
        .unwrap_or_default();
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost:{}\r\nConnection: close\r\n\r\n", addr.port());
    s.write_all(req.as_bytes()).unwrap();
    s.flush().unwrap();
    let mut resp = Vec::new();
    s.read_to_end(&mut resp).unwrap();
    let sep = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header separator");
    (
        String::from_utf8_lossy(&resp[..sep]).into_owned(),
        resp[sep + 4..].to_vec(),
        peer_der,
    )
}

fn wait_for_port(addr: SocketAddr) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(c) = TcpStream::connect(addr) {
            // Immediate close probes readiness without sending bytes (like Go's TestPlainHTTPRefused).
            drop(c);
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {addr}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn https_get_host_page_assets_and_req_tls_flag() {
    let cert = make_cert();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let opts = Options {
        tls_cert: cert.cert_path.to_string_lossy().into_owned(),
        tls_key: cert.key_path.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mut h = handler(|_| label("hi"), opts);
    h.mux.handle_func("/tls-check", |r, w| {
        w.write(if r.tls { b"tls=true" } else { b"tls=false" });
    });
    std::thread::spawn(move || {
        let _ = serve_handler(l, h);
    });

    let (head, body, peer_der) = https_get(addr, &cert.cert_der, "/");
    assert!(head.starts_with("HTTP/1.1 200 OK"), "unexpected head: {head}");
    assert_eq!(peer_der, cert.cert_der, "server presented unexpected certificate");
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("app.js"), "host page missing app.js: {html}");

    let (head_js, body_js, _) = https_get(addr, &cert.cert_der, "/app.js");
    assert!(head_js.starts_with("HTTP/1.1 200 OK"), "app.js head: {head_js}");
    assert!(!body_js.is_empty(), "app.js body empty");

    let (head_chk, body_chk, _) = https_get(addr, &cert.cert_der, "/tls-check");
    assert!(head_chk.starts_with("HTTP/1.1 200 OK"), "tls-check head: {head_chk}");
    assert_eq!(body_chk, b"tls=true");

    // HTTP/1.1 keep-alive: two sequential requests over a single TLS connection.
    {
        let mut s = tls_connect(addr, &cert.cert_der);
        let req1 = format!("GET /tls-check HTTP/1.1\r\nHost: localhost:{}\r\n\r\n", addr.port());
        s.write_all(req1.as_bytes()).unwrap();
        s.flush().unwrap();
        let mut resp1 = Vec::new();
        let mut buf = [0u8; 512];
        loop {
            let n = s.read(&mut buf).unwrap();
            assert!(n > 0, "unexpected EOF on keep-alive #1");
            resp1.extend_from_slice(&buf[..n]);
            if let Some(sep) = resp1.windows(4).position(|w| w == b"\r\n\r\n") {
                if resp1.len() >= sep + 4 + b"tls=true".len() {
                    break;
                }
            }
        }
        let r1 = String::from_utf8_lossy(&resp1);
        assert!(r1.starts_with("HTTP/1.1 200 OK") && r1.ends_with("tls=true"), "keep-alive #1: {r1:?}");

        let req2 = format!(
            "GET /tls-check HTTP/1.1\r\nHost: localhost:{}\r\nConnection: close\r\n\r\n",
            addr.port()
        );
        s.write_all(req2.as_bytes()).unwrap();
        s.flush().unwrap();
        let mut rest = Vec::new();
        s.read_to_end(&mut rest).unwrap();
        let r2 = String::from_utf8_lossy(&rest);
        assert!(r2.starts_with("HTTP/1.1 200 OK") && r2.ends_with("tls=true"), "keep-alive #2: {r2:?}");
    }
}

#[test]
fn wss_origin_and_cookie_authorize_over_tls() {
    let cert = make_cert();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let origin = format!("https://localhost:{}", addr.port());
    let opts = Options {
        tls_cert: cert.cert_path.to_string_lossy().into_owned(),
        tls_key: cert.key_path.to_string_lossy().into_owned(),
        allowed_origins: vec![origin.clone()],
        ..Default::default()
    }
    .authorize_with(|r| {
        if r.cookie("switchboard").is_some_and(|c| c.value == "good-tok") {
            Ok(json!("owner"))
        } else {
            Err("no switchboard token".into())
        }
    });
    std::thread::spawn(move || {
        let _ = serve_listener(l, |s| label(s.identity().as_str().unwrap_or("")), opts);
    });

    // Wrong Origin -> 403
    let tls = tls_connect(addr, &cert.cert_der);
    let req = tungstenite::http::Request::builder()
        .uri(format!("wss://localhost:{}/ws?vw=800&vh=600", addr.port()))
        .header("Host", format!("localhost:{}", addr.port()))
        .header("Origin", "https://evil.example")
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", tungstenite::handshake::client::generate_key())
        .body(())
        .unwrap();
    assert!(tungstenite::client(req, tls).is_err(), "wrong Origin must be rejected");

    // Matching Origin without cookie -> upgrades and sends {"t":"denied"}
    let tls = tls_connect(addr, &cert.cert_der);
    let req = tungstenite::http::Request::builder()
        .uri(format!("wss://localhost:{}/ws?vw=800&vh=600", addr.port()))
        .header("Host", format!("localhost:{}", addr.port()))
        .header("Origin", &origin)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", tungstenite::handshake::client::generate_key())
        .body(())
        .unwrap();
    let (mut ws, _) = tungstenite::client(req, tls).unwrap();
    let msg: Value = match ws.read().unwrap() {
        Message::Text(t) => serde_json::from_str(&t).unwrap(),
        other => panic!("expected denied text message, got {other:?}"),
    };
    assert_eq!(msg["t"], "denied");

    // Matching Origin + valid cookie -> mounts with identity "owner"
    let tls = tls_connect(addr, &cert.cert_der);
    let req = tungstenite::http::Request::builder()
        .uri(format!("wss://localhost:{}/ws?vw=800&vh=600", addr.port()))
        .header("Host", format!("localhost:{}", addr.port()))
        .header("Origin", &origin)
        .header("Cookie", "switchboard=good-tok")
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", tungstenite::handshake::client::generate_key())
        .body(())
        .unwrap();
    let (mut ws, _) = tungstenite::client(req, tls).unwrap();
    let msg: Value = match ws.read().unwrap() {
        Message::Text(t) => serde_json::from_str(&t).unwrap(),
        other => panic!("expected mount text message, got {other:?}"),
    };
    assert_eq!(msg["t"], "mount");
    assert_eq!(msg["root"]["p"]["text"], "owner");
}

#[test]
fn serve_opts_tls_refuses_plain_http_and_serves_https() {
    let cert = make_cert();
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = probe.local_addr().unwrap();
    drop(probe);

    let handler_hit = Arc::new(AtomicBool::new(false));
    let hit_clone = handler_hit.clone();
    let route_path = format!("/tls-plain-test-{}", addr.port());
    http::handle_func(&route_path, move |_, w| {
        hit_clone.store(true, Ordering::SeqCst);
        w.write(b"secret-ok");
    });

    let opts = Options {
        tls_cert: cert.cert_path.to_string_lossy().into_owned(),
        tls_key: cert.key_path.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let addr_str = addr.to_string();
    std::thread::spawn(move || {
        let _ = serve_opts(&addr_str, |_| label("tls-root"), opts);
    });
    wait_for_port(addr);

    // 1. Plain HTTP GET must be refused with 400 Bad Request, never leaking token or running handler.
    {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let req = format!(
            "GET {route_path}?token=secret-token-42 HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut resp = Vec::new();
        let _ = s.read_to_end(&mut resp);
        let text = String::from_utf8_lossy(&resp);
        assert!(
            text.starts_with("HTTP/1.0 400 Bad Request"),
            "expected 400 Bad Request for plain HTTP on TLS listener, got: {text:?}"
        );
        assert!(!text.contains("secret-token-42"), "plain HTTP echoed token: {text:?}");
        assert!(!text.contains("Set-Cookie"), "plain HTTP set a cookie: {text:?}");
        assert!(!handler_hit.load(Ordering::SeqCst), "plain HTTP invoked route handler!");
    }

    // 2. Fragmented plain HTTP ("GE" then "T /...") is also cleanly refused.
    {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(b"GE").unwrap();
        s.flush().unwrap();
        std::thread::sleep(Duration::from_millis(15));
        s.write_all(format!("T {route_path} HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
            .unwrap();
        let mut resp = Vec::new();
        let _ = s.read_to_end(&mut resp);
        let text = String::from_utf8_lossy(&resp);
        assert!(
            text.starts_with("HTTP/1.0 400 Bad Request"),
            "expected 400 Bad Request for fragmented plain HTTP, got: {text:?}"
        );
        assert!(!handler_hit.load(Ordering::SeqCst), "fragmented plain HTTP invoked route handler!");
    }

    // 3. Garbage non-HTTP non-TLS bytes fail the TLS handshake cleanly (TLS alert or EOF, never 200 OK).
    {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]).unwrap();
        let mut resp = Vec::new();
        let _ = s.read_to_end(&mut resp);
        assert!(
            !String::from_utf8_lossy(&resp).contains("200 OK"),
            "garbage bytes must not get 200 OK: {resp:?}"
        );
        assert!(!handler_hit.load(Ordering::SeqCst));
    }

    // 4. Subsequent real HTTPS request to the same listener succeeds and reaches the handler.
    let (head, body, peer_der) = https_get(addr, &cert.cert_der, &route_path);
    assert!(head.starts_with("HTTP/1.1 200 OK"), "HTTPS head: {head}");
    assert_eq!(body, b"secret-ok");
    assert_eq!(peer_der, cert.cert_der);
    assert!(handler_hit.load(Ordering::SeqCst));
}

#[test]
fn wss_mount_event_and_concurrent_server_push() {
    let cert = make_cert();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let opts = Options {
        tls_cert: cert.cert_path.to_string_lossy().into_owned(),
        tls_key: cert.key_path.to_string_lossy().into_owned(),
        ..Default::default()
    };

    let (handle_tx, handle_rx) = mpsc::channel();
    let (req_tls_tx, req_tls_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = serve_listener(
            l,
            move |s| {
                let _ = req_tls_tx.send(s.request().is_some_and(|r| r.tls));
                let status = label("initial");
                let status_click = status.clone();
                let btn = button("go").on_click(move || {
                    status_click.set_text("clicked");
                });
                let pinned = s.pin(status.clone());
                let _ = handle_tx.send((s.handle(), pinned));
                vstack().kids([status, btn])
            },
            opts,
        );
    });

    let tls = tls_connect(addr, &cert.cert_der);
    let url = format!("wss://localhost:{}/ws?vw=800&vh=600", addr.port());
    let (mut ws, resp) = tungstenite::client(&url, tls).expect("WSS handshake");
    assert_eq!(resp.status().as_u16(), 101);

    let read_json = |ws: &mut tungstenite::WebSocket<_>| -> Value {
        loop {
            match ws.read().expect("ws read") {
                Message::Text(t) => return serde_json::from_str(&t).unwrap(),
                _ => continue,
            }
        }
    };

    // Initial mount over WSS
    let mount_msg = read_json(&mut ws);
    assert_eq!(mount_msg["t"], "mount");
    let kids = mount_msg["root"]["kids"].as_array().unwrap();
    assert_eq!(kids[0]["p"]["text"], "initial");
    let btn_id = kids[1]["id"].as_i64().unwrap();
    assert!(req_tls_rx.recv_timeout(Duration::from_secs(2)).unwrap());

    // Client event -> server patch over WSS
    ws.send(Message::text(json!({"t": "ev", "id": btn_id, "ev": "click", "seq": 1}).to_string()))
        .unwrap();
    let patch_msg = read_json(&mut ws);
    assert_eq!(patch_msg["t"], "patch");
    assert!(
        patch_msg["ops"].to_string().contains("clicked"),
        "expected clicked patch: {patch_msg}"
    );

    // Concurrent server-initiated push while the server WS reader is blocked reading TLS!
    let (handle, pinned) = handle_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        pinned.update(|lbl| {
            lbl.set_text("pushed-async");
        });
    });
    let push_msg = read_json(&mut ws);
    assert_eq!(push_msg["t"], "patch");
    assert!(
        push_msg["ops"].to_string().contains("pushed-async"),
        "expected pushed-async patch: {push_msg}"
    );

    // Server close cleanly unblocks the WSS client
    handle.close();
    loop {
        match ws.read() {
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => continue,
            Ok(other) => panic!("expected close after handle.close(), got {other:?}"),
        }
    }
}

#[test]
fn tls_option_validation_errors() {
    let cert = make_cert();
    let other_cert = make_cert();
    let dir = tempfile::tempdir().unwrap();

    // Only tls_cert set
    let err = serve_opts(
        "127.0.0.1:0",
        |_| label("x"),
        Options { tls_cert: cert.cert_path.to_string_lossy().into_owned(), ..Default::default() },
    )
    .unwrap_err();
    assert!(matches!(err, Error::Tls(_)), "expected Error::Tls, got {err:?}");

    // Only tls_key set
    let err = serve_opts(
        "127.0.0.1:0",
        |_| label("x"),
        Options { tls_key: cert.key_path.to_string_lossy().into_owned(), ..Default::default() },
    )
    .unwrap_err();
    assert!(matches!(err, Error::Tls(_)), "expected Error::Tls, got {err:?}");

    // Missing cert file
    let err = serve_opts(
        "127.0.0.1:0",
        |_| label("x"),
        Options {
            tls_cert: dir.path().join("no-such-cert.pem").to_string_lossy().into_owned(),
            tls_key: cert.key_path.to_string_lossy().into_owned(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::Tls(_)), "expected Error::Tls for missing cert, got {err:?}");

    // Missing key file
    let err = serve_opts(
        "127.0.0.1:0",
        |_| label("x"),
        Options {
            tls_cert: cert.cert_path.to_string_lossy().into_owned(),
            tls_key: dir.path().join("no-such-key.pem").to_string_lossy().into_owned(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::Tls(_)), "expected Error::Tls for missing key, got {err:?}");

    // Invalid PEM files
    let bad_pem = dir.path().join("bad.pem");
    std::fs::write(&bad_pem, "not pem data at all").unwrap();
    let err = serve_opts(
        "127.0.0.1:0",
        |_| label("x"),
        Options {
            tls_cert: bad_pem.to_string_lossy().into_owned(),
            tls_key: cert.key_path.to_string_lossy().into_owned(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::Tls(_)), "expected Error::Tls for bad cert PEM, got {err:?}");

    let err = serve_opts(
        "127.0.0.1:0",
        |_| label("x"),
        Options {
            tls_cert: cert.cert_path.to_string_lossy().into_owned(),
            tls_key: bad_pem.to_string_lossy().into_owned(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::Tls(_)), "expected Error::Tls for bad key PEM, got {err:?}");

    // Mismatched cert and key
    let err = serve_opts(
        "127.0.0.1:0",
        |_| label("x"),
        Options {
            tls_cert: cert.cert_path.to_string_lossy().into_owned(),
            tls_key: other_cert.key_path.to_string_lossy().into_owned(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::Tls(_)), "expected Error::Tls for mismatched key, got {err:?}");

    // Unix socket + TLS rejected
    let sock = dir.path().join("test.sock");
    let err = serve_opts(
        &format!("unix:{}", sock.display()),
        |_| label("x"),
        Options {
            tls_cert: cert.cert_path.to_string_lossy().into_owned(),
            tls_key: cert.key_path.to_string_lossy().into_owned(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("unix socket"),
        "expected unix socket TLS error, got: {err}"
    );

    #[cfg(unix)]
    {
        let ul = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let err = serve_listener(
            ul,
            |_| label("x"),
            Options {
                tls_cert: cert.cert_path.to_string_lossy().into_owned(),
                tls_key: cert.key_path.to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("unix socket"),
            "expected unix listener TLS error, got: {err}"
        );
    }
}
