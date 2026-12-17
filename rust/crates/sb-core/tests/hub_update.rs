//! Port of hub_update_test.go.

use ed25519_dalek::{Signer, SigningKey};
use flate2::write::GzEncoder;
use flate2::Compression;
use sb_core::hub_update::UpdateError;
use sb_core::{Agent, Hub, Meta, State};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;

struct FakeRelease {
    url: String,
    hits: Arc<AtomicI32>,
    stop: Arc<AtomicBool>,
}

impl Drop for FakeRelease {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Poke listener so accept wakes up.
        if let Some(addr) = self.url.strip_prefix("http://") {
            let _ = std::net::TcpStream::connect(addr);
        }
    }
}

fn release_key() -> SigningKey {
    SigningKey::from_bytes(&[42u8; 32])
}

fn linux_tarball(bin: &str) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut tw = tar::Builder::new(&mut gz);
        for (name, body) in [
            ("share/applications/switchboard.desktop", "[Desktop Entry]"),
            ("bin/switchboard", bin),
        ] {
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o755);
            h.set_size(body.len() as u64);
            h.set_cksum();
            tw.append_data(&mut h, name, body.as_bytes()).unwrap();
        }
        tw.finish().unwrap();
    }
    gz.finish().unwrap()
}

fn serve_linux_release(tag: &str, bin: &str) -> FakeRelease {
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    files.insert("Switchboard-linux-amd64.tar.gz".into(), linux_tarball(bin));
    let mut sums = String::new();
    for (name, data) in &files {
        let mut h = Sha256::new();
        h.update(data);
        sums.push_str(&format!("{}  {name}\n", hex::encode(h.finalize())));
    }
    let sig = release_key().sign(sums.as_bytes()).to_bytes().to_vec();
    files.insert("SHA256SUMS".into(), sums.into_bytes());
    files.insert("SHA256SUMS.sig".into(), sig);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicI32::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let (hits2, stop2, tag_s) = (hits.clone(), stop.clone(), tag.to_string());

    std::thread::spawn(move || {
        let latest_path = format!("/repos/{}/releases/latest", sb_update::REPO);
        let dl_prefix = format!("/{}/releases/download/{tag_s}/", sb_update::REPO);
        for stream in listener.incoming().flatten() {
            if stop2.load(Ordering::SeqCst) {
                break;
            }
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).is_err() || req_line.is_empty() {
                continue;
            }
            // Drain headers.
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                    break;
                }
            }
            hits2.fetch_add(1, Ordering::SeqCst);
            let path = req_line.split_whitespace().nth(1).unwrap_or("");
            let mut out = stream;
            if path == latest_path {
                let body = format!(r#"{{"tag_name":{tag_s:?}}}"#);
                let _ = write!(
                    out,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            } else if let Some(name) = path.strip_prefix(&dl_prefix) {
                if let Some(body) = files.get(name) {
                    let _ = write!(
                        out,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = out.write_all(body);
                } else {
                    let _ = write!(out, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            } else {
                let _ = write!(out, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
            let _ = out.flush();
        }
    });

    FakeRelease { url: format!("http://{addr}"), hits, stop }
}

fn test_updater(rel: &FakeRelease, dir: &std::path::Path, version: &str, goos: &str) -> Arc<sb_update::Updater> {
    let mut u = sb_update::Updater::new(version, dir.join("update"));
    u.goos = goos.into();
    u.goarch = "amd64".into();
    u.api = rel.url.clone();
    u.dl = rel.url.clone();
    u.key = release_key().verifying_key().to_bytes().to_vec();
    Arc::new(u)
}

#[test]
fn restarting_to_update_names_the_sessions_mid_turn() {
    let h = Hub::new(BTreeMap::new(), "");
    h.dispatcher.mu.lock().state = State::Working;
    let mk = |title: &str, st: State| {
        let a = Agent::new(Arc::downgrade(&h), Meta { title: title.into(), ..Default::default() });
        a.mu.lock().state = st;
        a
    };
    h.mu.lock().agents = vec![
        mk("Ford", State::Working),
        mk("Zaphod", State::Done),
        mk("Trillian", State::Starting),
        mk("Arthur", State::NeedsYou),
    ];
    let got = h.mid_turn();
    assert_eq!(got, vec!["Dispatcher", "Ford", "Trillian"]);
}

#[test]
fn checking_for_updates_with_automatic_updates_on_downloads_the_release() {
    let rel = serve_linux_release("v0.2.0", "new");
    let tmp = tempfile::tempdir().unwrap();
    let u = test_updater(&rel, tmp.path(), "0.1.0", "linux");
    let h = Hub::new(BTreeMap::new(), "");
    h.install_updater(u);
    let (tag, ready) = h.check_for_updates().unwrap();
    assert_eq!(tag, "v0.2.0");
    assert!(ready);
    assert_eq!(h.update_ready(), "v0.2.0");
}

#[test]
fn checking_for_updates_with_automatic_updates_off_only_reports_the_release() {
    let rel = serve_linux_release("v0.2.0", "new");
    let tmp = tempfile::tempdir().unwrap();
    let u = test_updater(&rel, tmp.path(), "0.1.0", "linux");
    let h = Hub::new(BTreeMap::new(), "");
    h.mu.lock().settings.updates_off = true;
    h.install_updater(u.clone());

    let (tag, ready) = h.check_for_updates().unwrap();
    assert_eq!(tag, "v0.2.0");
    assert!(!ready);
    assert_eq!(rel.hits.load(Ordering::SeqCst), 1, "want only the release lookup");

    let tag = h.download_update().unwrap();
    assert_eq!(tag, "v0.2.0");
    assert_eq!(u.ready_tag(), "v0.2.0", "the downloaded release is not staged");
}

#[test]
fn checking_for_updates_on_the_latest_release_is_up_to_date() {
    let rel = serve_linux_release("v0.2.0", "new");
    for off in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let u = test_updater(&rel, tmp.path(), "0.2.0", "linux");
        let h = Hub::new(BTreeMap::new(), "");
        h.mu.lock().settings.updates_off = off;
        h.install_updater(u);
        let (tag, ready) = h.check_for_updates().unwrap();
        assert!(tag.is_empty() && !ready, "updates off {off}: got {tag:?}, ready {ready}");
    }
}

#[test]
fn a_build_that_cannot_update_says_so() {
    let h = Hub::new(BTreeMap::new(), "");
    let err = h.check_for_updates().unwrap_err();
    assert_eq!(err.downcast_ref::<UpdateError>(), Some(&UpdateError::NoSelfUpdate));
    let err = h.download_update().unwrap_err();
    assert_eq!(err.downcast_ref::<UpdateError>(), Some(&UpdateError::NoSelfUpdate));
}

#[test]
fn the_update_tool_downloads_a_newer_release_and_does_not_restart() {
    let rel = serve_linux_release("v0.3.0", "new");
    let tmp = tempfile::tempdir().unwrap();
    let u = test_updater(&rel, tmp.path(), "0.2.0", "linux");
    let restarted = Arc::new(AtomicBool::new(false));
    let r2 = restarted.clone();
    let h = Hub::new(BTreeMap::new(), "");
    {
        let mut i = h.mu.lock();
        i.settings.updates_off = true;
        i.restart = Some(Arc::new(move || {
            r2.store(true, Ordering::SeqCst);
            Ok(())
        }));
    }
    h.install_updater(u.clone());

    let (cur, tag) = h.fetch_update().unwrap();
    assert_eq!(cur, "0.2.0");
    assert_eq!(tag, "v0.3.0");
    assert_eq!(u.ready_tag(), "v0.3.0", "the newer release is not staged");
    assert_eq!(h.update_ready(), "v0.3.0", "UpdateReady should show v0.3.0 even with automatic updates off");
    assert!(!restarted.load(Ordering::SeqCst), "the tool restarted Switchboard");
}
