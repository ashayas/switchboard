//! Port of serve.go: `-addr` serves the UI to browsers, guarded by a token cookie.

use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::web::{Cookie, Request, Response, SameSite, STATUS_FOUND, STATUS_UNAUTHORIZED};

pub const BROWSER_COOKIE: &str = "switchboard";
pub const OLD_COPY_EXIT_WAIT: Duration = Duration::from_secs(5);

pub type Authorize = Arc<dyn Fn(&Request) -> Result<serde_json::Value, String> + Send + Sync>;

/// The serve options handed to caution (caution::Options, the fields Switchboard sets).
#[derive(Clone, Default)]
pub struct ServeOptions {
    pub authorize: Option<Authorize>,
    pub allowed_origins: Vec<String>,
    pub tls_cert: String,
    pub tls_key: String,
}

pub struct BrowserServer {
    pub addr: String,
    pub token: String,
    pub fingerprint: String,
    pub opts: ServeOptions,
}

/// Go's net.SplitHostPort.
pub fn split_host_port(addr: &str) -> anyhow::Result<(String, String)> {
    let missing = || anyhow::anyhow!("address {addr}: missing port in address");
    if let Some(rest) = addr.strip_prefix('[') {
        let (host, after) = rest.split_once(']').ok_or_else(|| anyhow::anyhow!("address {addr}: missing ']' in address"))?;
        let port = after.strip_prefix(':').ok_or_else(missing)?;
        return Ok((host.to_string(), port.to_string()));
    }
    let (host, port) = addr.rsplit_once(':').ok_or_else(missing)?;
    if host.contains(':') {
        anyhow::bail!("address {addr}: too many colons in address");
    }
    Ok((host.to_string(), port.to_string()))
}

/// Go's net.JoinHostPort.
pub fn join_host_port(host: &str, port: &str) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// 16 random bytes as hex (mcp.go newToken).
pub fn new_token() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut b);
    }
    hex::encode(b)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

impl BrowserServer {
    pub fn new(addr: &str) -> anyhow::Result<Arc<BrowserServer>> {
        let (mut host, port) = split_host_port(addr)?;
        if host.is_empty() {
            host = "127.0.0.1".into();
        }
        let addr = join_host_port(&host, &port);
        let mut allowed = Vec::new();
        let unspecified = crate::tls::parse_ip(&host).map(|ip| ip.is_unspecified()).unwrap_or(false);
        if !unspecified {
            allowed.push(format!("https://{addr}"));
            if host == "127.0.0.1" || host == "::1" {
                allowed.push(format!("https://{}", join_host_port("localhost", &port)));
            }
        }
        let token = new_token();
        let tok = token.clone();
        let authorize: Authorize = Arc::new(move |r: &Request| {
            if !signed_in(&tok, r) {
                return Err("no switchboard token".into());
            }
            Ok(serde_json::Value::String("owner".into()))
        });
        Ok(Arc::new(BrowserServer {
            addr,
            token,
            fingerprint: String::new(),
            opts: ServeOptions { authorize: Some(authorize), allowed_origins: allowed, ..Default::default() },
        }))
    }

    pub fn url(&self) -> String {
        format!("https://{}/?token={}", self.addr, self.token)
    }

    pub fn matches(&self, s: &str) -> bool {
        constant_time_eq(s.as_bytes(), self.token.as_bytes())
    }

    pub fn signed_in(&self, r: &Request) -> bool {
        signed_in(&self.token, r)
    }

    /// The handler for "/".
    pub fn page(&self, r: &Request, w: &mut Response) {
        if let Some(t) = r.query("token") {
            if !t.is_empty() && self.matches(&t) {
                w.set_cookie(&Cookie {
                    name: BROWSER_COOKIE.into(),
                    value: self.token.clone(),
                    path: "/".into(),
                    http_only: true,
                    secure: true,
                    same_site: SameSite::Strict,
                });
                w.redirect("/", STATUS_FOUND);
                return;
            }
        }
        if !self.signed_in(r) {
            w.error("Open the link Switchboard printed when it started.", STATUS_UNAUTHORIZED);
            return;
        }
        host_page(r, w);
    }

    /// Convert to `caution::Options` for `caution::serve_opts`.
    pub fn caution_options(&self) -> caution::Options {
        let tok = self.token.clone();
        caution::Options {
            authorize: Some(Arc::new(move |r: &caution::http::Request| {
                let ok = r
                    .cookie(BROWSER_COOKIE)
                    .is_some_and(|c| constant_time_eq(c.value.as_bytes(), tok.as_bytes()));
                if !ok {
                    return Err("no switchboard token".into());
                }
                Ok(serde_json::Value::String("owner".into()))
            })),
            allowed_origins: self.opts.allowed_origins.clone(),
            tls_cert: self.opts.tls_cert.clone(),
            tls_key: self.opts.tls_key.clone(),
            ..Default::default()
        }
    }

    /// Handle `"/"` directly on `caution::http::Request`/`Response` (Go `BrowserServer.page`).
    pub fn caution_page(&self, r: &caution::http::Request, w: &mut caution::http::Response) {
        if let Some(t) = r.query("token") {
            if !t.is_empty() && self.matches(&t) {
                w.set_cookie(&caution::http::Cookie {
                    name: BROWSER_COOKIE.into(),
                    value: self.token.clone(),
                    path: "/".into(),
                    http_only: true,
                    secure: true,
                    same_site: caution::http::SameSite::Strict,
                    ..Default::default()
                });
                w.redirect("/", caution::http::STATUS_FOUND);
                return;
            }
        }
        let ok = r
            .cookie(BROWSER_COOKIE)
            .is_some_and(|c| constant_time_eq(c.value.as_bytes(), self.token.as_bytes()));
        if !ok {
            w.error(
                "Open the link Switchboard printed when it started.",
                caution::http::STATUS_UNAUTHORIZED,
            );
            return;
        }
        caution::host_page(r, w);
    }

    /// Go's `(b *browserServer) serve(mount caution.MountFunc) error`.
    pub fn serve(
        self: Arc<Self>,
        mount: impl Fn(&caution::Session) -> caution::Node + Send + Sync + 'static,
    ) -> anyhow::Result<()> {
        caution::serve_terminal();
        let b_page = self.clone();
        caution::http::handle_func("/", move |r, w| b_page.caution_page(r, w));
        caution::serve_opts(&self.addr, mount, self.caution_options()).map_err(Into::into)
    }

    /// Go's useTLS (tls.go): the given pair, or a self-signed one kept in `self_signed_dir`.
    pub fn use_tls(&mut self, cert_file: &str, key_file: &str, self_signed_dir: &std::path::Path) -> anyhow::Result<()> {
        if cert_file.is_empty() != key_file.is_empty() {
            anyhow::bail!("-tls-cert and -tls-key go together");
        }
        let (cert, key) = if cert_file.is_empty() {
            let (host, _) = split_host_port(&self.addr)?;
            let (c, k) = crate::tls::ensure_self_signed(self_signed_dir, &crate::tls::cert_names(&host), std::time::SystemTime::now())?;
            (c, k)
        } else {
            (cert_file.into(), key_file.into())
        };
        let pair = crate::tls::load_key_pair(&cert, &key)?;
        self.opts.tls_cert = cert.to_string_lossy().into_owned();
        self.opts.tls_key = key.to_string_lossy().into_owned();
        self.fingerprint = crate::tls::fingerprint(&pair.chain[0]);
        Ok(())
    }
}

fn signed_in(token: &str, r: &Request) -> bool {
    matches!(r.cookie(BROWSER_COOKIE), Some(c) if constant_time_eq(c.value.as_bytes(), token.as_bytes()))
}

/// caution.HostPage: the page for "/", 404 elsewhere.
pub fn host_page(r: &Request, w: &mut Response) {
    if r.path != "/" {
        w.error("404 page not found", crate::web::STATUS_NOT_FOUND);
        return;
    }
    w.set_header("Content-Type", "text/html; charset=utf-8");
    w.set_header("Cache-Control", "no-cache");
    w.write(caution_web::host_page(caution_web::HostPageOptions::default()).as_bytes());
}

/// After an update relaunch the old copy may still hold the port for a moment.
pub fn wait_for_port_held_by_the_old_copy(addr: &str) {
    let deadline = Instant::now() + OLD_COPY_EXIT_WAIT;
    loop {
        if TcpListener::bind(addr).is_ok() || Instant::now() > deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_mode_binds_loopback_unless_a_host_is_given() {
        for (inp, want) in [(":8790", "127.0.0.1:8790"), ("localhost:8790", "localhost:8790"), ("0.0.0.0:42", "0.0.0.0:42")] {
            let b = BrowserServer::new(inp).unwrap();
            assert_eq!(b.addr, want, "-addr {inp}");
        }
        let b = BrowserServer::new(":8790").unwrap();
        let o = &b.opts.allowed_origins;
        assert!(o.contains(&"https://127.0.0.1:8790".to_string()) && o.contains(&"https://localhost:8790".to_string()), "allowed origins {o:?}");
        assert!(b.url().starts_with("https://") && b.url().contains(&format!("token={}", b.token)), "the printed link {} has no token", b.url());
        assert!(BrowserServer::new("0.0.0.0:42").unwrap().opts.allowed_origins.is_empty());
        assert_eq!(BrowserServer::new("[::1]:9").unwrap().opts.allowed_origins, vec!["https://[::1]:9", "https://localhost:9"]);
        assert!(BrowserServer::new("8790").is_err());
    }

    #[test]
    fn browser_mode_refuses_a_connection_without_the_token() {
        let b = BrowserServer::new(":8790").unwrap();
        let auth = b.opts.authorize.clone().unwrap();
        let mut r = Request::new("GET", "/ws");
        assert!(auth(&r).is_err(), "a connection with no cookie was allowed");
        r.add_cookie(&Cookie { name: BROWSER_COOKIE.into(), value: "vogon-guess".into(), ..Default::default() });
        assert!(auth(&r).is_err(), "a connection with a wrong cookie was allowed");

        let mut rec = Response::default();
        b.page(&Request::new("GET", "/"), &mut rec);
        assert_eq!(rec.status(), STATUS_UNAUTHORIZED, "the page without a token");

        let mut rec = Response::default();
        b.page(&Request::new("GET", &format!("/?token={}", b.token)), &mut rec);
        assert!(rec.status() == STATUS_FOUND && rec.header("Location") == Some("/"), "the page with the token answered {} to {:?}", rec.status(), rec.header("Location"));
        let cookies = rec.cookies();
        assert!(
            cookies.len() == 1 && cookies[0].http_only && cookies[0].secure && cookies[0].same_site == SameSite::Strict,
            "cookies {cookies:?}"
        );
        let mut r = Request::new("GET", "/ws");
        r.add_cookie(&cookies[0]);
        assert!(auth(&r).is_ok(), "the cookie from the link was refused");
        let mut rec = Response::default();
        let mut r = Request::new("GET", "/");
        r.add_cookie(&cookies[0]);
        b.page(&r, &mut rec);
        assert!(rec.status() == 200 && String::from_utf8_lossy(rec.body()).contains("app.js"), "the page with the cookie answered {}", rec.status());
    }

    #[test]
    fn tls_flags_pair() {
        let t = tempfile::tempdir().unwrap();
        let mut b = Arc::try_unwrap(BrowserServer::new(":8790").unwrap()).ok().unwrap();
        assert!(b.use_tls("/dent/cert.pem", "", t.path()).is_err(), "-tls-cert without -tls-key was accepted");
    }

    #[test]
    fn tls_user_cert() {
        let t = tempfile::tempdir().unwrap();
        let (c, k) = crate::tls::ensure_self_signed(&t.path().join("own"), &["deep-thought.local".into()], std::time::SystemTime::now()).unwrap();
        let mut b = Arc::try_unwrap(BrowserServer::new(":8790").unwrap()).ok().unwrap();
        b.use_tls(c.to_str().unwrap(), k.to_str().unwrap(), &t.path().join("made")).unwrap();
        assert_eq!((b.opts.tls_cert.as_str(), b.opts.tls_key.as_str()), (c.to_str().unwrap(), k.to_str().unwrap()));
        assert!(!t.path().join("made").exists(), "a self-signed certificate was made though one was given");
        assert!(!b.fingerprint.is_empty());
    }

    #[test]
    fn plain_http_refused() {
        use std::io::{Read, Write};
        use std::net::TcpStream;

        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        drop(l);

        let dir = tempfile::tempdir().unwrap();
        let mut b = Arc::try_unwrap(BrowserServer::new(&addr).unwrap()).ok().unwrap();
        b.use_tls("", "", dir.path()).unwrap();
        let b = Arc::new(b);

        let srv_addr = b.addr.clone();
        let srv_opts = b.caution_options();
        std::thread::spawn(move || {
            let _ = caution::serve_opts(&srv_addr, |_| caution::panel(), srv_opts);
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if TcpStream::connect(&b.addr).is_ok() {
                break;
            }
            assert!(Instant::now() < deadline, "server did not listen on {}", b.addr);
            std::thread::sleep(Duration::from_millis(20));
        }

        // 1. Plain HTTP on the TLS port must answer 400 Bad Request, never leak the token or set a cookie.
        let mut plain = TcpStream::connect(&b.addr).unwrap();
        plain.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            plain,
            "GET /?token={} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            b.token, b.addr
        )
        .unwrap();
        let mut resp = Vec::new();
        let _ = plain.read_to_end(&mut resp);
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(
            (resp_str.starts_with("HTTP/1.0 400 ") || resp_str.starts_with("HTTP/1.1 400 "))
                && !resp_str.contains(&b.token)
                && !resp_str.to_ascii_lowercase().contains("set-cookie:"),
            "plain HTTP answered {resp_str:?}"
        );

        // 2. HTTPS handshake serves the certificate matching the printed SHA-256 fingerprint.
        #[derive(Debug)]
        struct PinCheck(Arc<parking_lot::Mutex<String>>);
        impl rustls::client::danger::ServerCertVerifier for PinCheck {
            fn verify_server_cert(
                &self,
                end_entity: &rustls::pki_types::CertificateDer<'_>,
                _intermediates: &[rustls::pki_types::CertificateDer<'_>],
                _server_name: &rustls::pki_types::ServerName<'_>,
                _ocsp_response: &[u8],
                _now: rustls::pki_types::UnixTime,
            ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
                *self.0.lock() = crate::tls::fingerprint(end_entity.as_ref());
                Ok(rustls::client::danger::ServerCertVerified::assertion())
            }
            fn verify_tls12_signature(
                &self,
                _message: &[u8],
                _cert: &rustls::pki_types::CertificateDer<'_>,
                _dss: &rustls::DigitallySignedStruct,
            ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
                Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
            }
            fn verify_tls13_signature(
                &self,
                _message: &[u8],
                _cert: &rustls::pki_types::CertificateDer<'_>,
                _dss: &rustls::DigitallySignedStruct,
            ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
                Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
            }
            #[allow(deprecated)]
            fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
                rustls::crypto::ring::default_provider()
                    .signature_verification_algorithms
                    .supported_schemes()
            }
        }

        let seen = Arc::new(parking_lot::Mutex::new(String::new()));
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinCheck(seen.clone())))
            .with_no_client_auth();
        let server_name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
        let conn = rustls::ClientConnection::new(Arc::new(cfg), server_name).unwrap();
        let tcp = TcpStream::connect(&b.addr).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut tls = rustls::StreamOwned::new(conn, tcp);
        write!(
            tls,
            "GET /?token={} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            b.token, b.addr
        )
        .unwrap();
        let mut tls_resp = Vec::new();
        let _ = tls.read_to_end(&mut tls_resp);
        let tls_str = String::from_utf8_lossy(&tls_resp);
        assert!(tls_str.starts_with("HTTP/1.1 "), "HTTPS response: {tls_str:?}");
        assert_eq!(*seen.lock(), b.fingerprint, "served fingerprint != printed fingerprint");
    }

    #[test]
    fn caution_page_and_options_enforce_token() {
        let b = BrowserServer::new(":8790").unwrap();
        let opts = b.caution_options();
        let auth = opts.authorize.unwrap();
        let mut r = caution::http::Request::default();
        r.method = "GET".into();
        r.path = "/ws".into();
        assert!(auth(&r).is_err());

        let mut w = caution::http::Response::default();
        let mut req_tok = caution::http::Request::default();
        req_tok.method = "GET".into();
        req_tok.path = "/".into();
        req_tok.raw_query = format!("token={}", b.token);
        b.caution_page(&req_tok, &mut w);
        assert_eq!(w.status(), caution::http::STATUS_FOUND);

        let mut r_ok = caution::http::Request::default();
        r_ok.method = "GET".into();
        r_ok.path = "/ws".into();
        r_ok.headers.push(("Cookie".into(), format!("{BROWSER_COOKIE}={}", b.token)));
        assert_eq!(auth(&r_ok).unwrap(), serde_json::Value::String("owner".into()));
    }
}
