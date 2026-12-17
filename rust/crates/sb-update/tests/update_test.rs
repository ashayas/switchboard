use ed25519_dalek::{Signer, SigningKey};
use sb_update::*;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
fn tarball(body: &str) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    {
        let mut tar = tar::Builder::new(&mut gz);
        for (n, b) in [
            ("share/applications/switchboard.desktop", "[Desktop Entry]"),
            ("bin/switchboard", body),
        ] {
            let mut h = tar::Header::new_gnu();
            h.set_size(b.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            tar.append_data(&mut h, n, b.as_bytes()).unwrap();
        }
        tar.finish().unwrap()
    }
    gz.finish().unwrap()
}
fn zipfile(body: &str) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    z.start_file("Switchboard.exe", zip::write::SimpleFileOptions::default())
        .unwrap();
    z.write_all(body.as_bytes()).unwrap();
    z.finish().unwrap().into_inner()
}
fn signed(files: &mut BTreeMap<String, Vec<u8>>) {
    files.remove("SHA256SUMS.sig");
    let sums = files
        .iter()
        .map(|(n, b)| format!("{}  {n}\n", hex::encode(Sha256::digest(b))))
        .collect::<String>();
    let sig = SigningKey::from_bytes(&[42; 32]).sign(sums.as_bytes());
    files.insert("SHA256SUMS".into(), sums.into_bytes());
    files.insert("SHA256SUMS.sig".into(), sig.to_bytes().to_vec());
}
struct Fixture {
    pub u: Updater,
    pub hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    h: Option<std::thread::JoinHandle<()>>,
    _dir: tempfile::TempDir,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.h.take().unwrap().join().unwrap();
    }
}
fn fixture(
    version: &str,
    tag: &str,
    os: &str,
    mut files: BTreeMap<String, Vec<u8>>,
    edit: impl FnOnce(&mut BTreeMap<String, Vec<u8>>),
) -> Fixture {
    signed(&mut files);
    edit(&mut files);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let (hh, ss) = (hits.clone(), stop.clone());
    let tag = tag.to_owned();
    let h = std::thread::spawn(move || {
        while !ss.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let mut b = [0; 4096];
            let n = stream.read(&mut b).unwrap();
            let req = String::from_utf8_lossy(&b[..n]);
            let path = req.split_whitespace().nth(1).unwrap_or("");
            hh.fetch_add(1, Ordering::SeqCst);
            let body = if path == format!("/repos/{REPO}/releases/latest") {
                Some(
                    format!("{{\"tag_name\":{}}}", serde_json::to_string(&tag).unwrap())
                        .into_bytes(),
                )
            } else {
                files.get(path.rsplit('/').next().unwrap_or("")).cloned()
            };
            let status = if body.is_some() {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let body = body.unwrap_or_default();
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    let d = tempfile::tempdir().unwrap();
    let mut u = Updater::new(version, d.path().join("update"));
    u.goos = os.into();
    u.goarch = "amd64".into();
    u.api = url.clone();
    u.dl = url;
    u.key = SigningKey::from_bytes(&[42; 32])
        .verifying_key()
        .to_bytes()
        .to_vec();
    Fixture {
        u,
        hits,
        stop,
        h: Some(h),
        _dir: d,
    }
}
fn linux(v: &str, t: &str, edit: impl FnOnce(&mut BTreeMap<String, Vec<u8>>)) -> Fixture {
    fixture(
        v,
        t,
        "linux",
        BTreeMap::from([("Switchboard-linux-amd64.tar.gz".into(), tarball("new"))]),
        edit,
    )
}
#[test]
fn a_dev_build_never_asks_for_an_update() {
    let f = linux("dev", "v0.2.0", |_| {});
    assert_eq!(f.u.check_and_stage().unwrap(), "");
    assert_eq!(f.hits.load(Ordering::SeqCst), 0)
}
#[test]
fn a_newer_release_is_downloaded_checked_and_staged() {
    let f = linux("0.1.0", "v0.2.0", |_| {});
    assert_eq!(f.u.check_and_stage().unwrap(), "v0.2.0");
    assert_eq!(
        fs::read(f.u.read_staged().unwrap().payload).unwrap(),
        b"new"
    )
}
#[test]
fn the_same_or_an_older_release_stages_nothing() {
    for t in ["v0.2.0", "v0.1.9", "garbage"] {
        let f = linux("0.2.0", t, |_| {});
        assert_eq!(f.u.check_and_stage().unwrap(), "")
    }
}
#[test]
fn a_download_that_fails_its_checksum_is_not_staged() {
    let f = linux("0.1.0", "v0.2.0", |m| {
        m.insert("Switchboard-linux-amd64.tar.gz".into(), tarball("tampered"));
    });
    assert!(f.u.check_and_stage().is_err());
    assert!(f.u.read_staged().is_err())
}
#[test]
fn windows_stages_the_exe_from_its_zip() {
    let f = fixture(
        "0.1.0",
        "v0.2.0",
        "windows",
        BTreeMap::from([("Switchboard-windows-amd64.zip".into(), zipfile("new exe"))]),
        |_| {},
    );
    f.u.check_and_stage().unwrap();
    let s = f.u.read_staged().unwrap();
    assert_eq!(fs::read(&s.payload).unwrap(), b"new exe");
    assert_eq!(s.payload.file_name().unwrap(), "Switchboard.exe")
}
#[test]
fn each_platform_updates_from_its_own_release_file() {
    for (o, a, w) in [
        ("darwin", "arm64", "Switchboard-macos-universal.zip"),
        ("darwin", "amd64", "Switchboard-macos-universal.zip"),
        ("linux", "amd64", "Switchboard-linux-amd64.tar.gz"),
        ("linux", "arm64", "Switchboard-linux-arm64.tar.gz"),
        ("windows", "amd64", "Switchboard-windows-amd64.zip"),
    ] {
        assert_eq!(asset_for(o, a).unwrap(), w)
    }
    for (o, a) in [("windows", "arm64"), ("linux", "386"), ("freebsd", "amd64")] {
        assert!(asset_for(o, a).is_err())
    }
}
fn staged(v: &str) -> (Fixture, tempfile::TempDir, std::path::PathBuf) {
    let mut f = linux("0.1.0", "v0.2.0", |_| {});
    f.u.check_and_stage().unwrap();
    f.u.version = v.into();
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("switchboard");
    fs::write(&p, "old").unwrap();
    (f, d, p)
}
#[test]
fn installing_a_staged_release_replaces_the_install_and_clears_the_stage() {
    let (f, _d, p) = staged("0.1.0");
    assert!(f.u.install_staged(&p).unwrap());
    assert_eq!(fs::read(p).unwrap(), b"new");
    assert!(!f.u.dir.exists())
}
#[test]
fn a_staged_release_that_is_not_newer_is_deleted_not_installed() {
    let (f, _d, p) = staged("0.2.0");
    assert!(!f.u.install_staged(&p).unwrap());
    assert_eq!(fs::read(p).unwrap(), b"old");
    assert!(!f.u.dir.exists())
}
#[test]
fn with_updates_turned_off_a_staged_release_is_not_installed_at_launch() {
    let (f, _d, p) = staged("0.1.0");
    assert!(!f.u.at_launch(true, &p).unwrap());
    assert_eq!(fs::read(&p).unwrap(), b"old");
    assert!(f.u.at_launch(false, &p).unwrap())
}
#[test]
fn a_failed_swap_puts_the_old_install_back() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("switchboard");
    fs::write(&p, "old").unwrap();
    assert!(swap_install(&p, &d.path().join("missing")).is_err());
    assert_eq!(fs::read(p).unwrap(), b"old")
}
#[test]
fn a_release_without_a_signature_is_not_staged() {
    let f = linux("0.1.0", "v0.2.0", |m| {
        m.remove("SHA256SUMS.sig");
    });
    let e = f.u.check_and_stage().unwrap_err();
    assert!(e.to_string().contains("signature"));
    assert!(f.u.read_staged().is_err())
}
#[test]
fn a_release_signed_by_another_key_is_not_staged() {
    let f = linux("0.1.0", "v0.2.0", |m| {
        let sig = SigningKey::from_bytes(&[7; 32]).sign(&m["SHA256SUMS"]);
        m.insert("SHA256SUMS.sig".into(), sig.to_bytes().to_vec());
    });
    assert!(f
        .u
        .check_and_stage()
        .unwrap_err()
        .to_string()
        .contains("signature"));
    assert!(f.u.read_staged().is_err())
}
#[test]
fn a_tampered_release_with_matching_checksums_fails_its_signature() {
    let f = linux("0.1.0", "v0.2.0", |m| {
        let sig = m["SHA256SUMS.sig"].clone();
        m.insert("Switchboard-linux-amd64.tar.gz".into(), tarball("tampered"));
        signed(m);
        m.insert("SHA256SUMS.sig".into(), sig);
    });
    assert!(f
        .u
        .check_and_stage()
        .unwrap_err()
        .to_string()
        .contains("signature"))
}
#[test]
fn a_build_without_a_release_key_stages_nothing() {
    let mut f = linux("0.1.0", "v0.2.0", |_| {});
    f.u.key.clear();
    assert!(f
        .u
        .check_and_stage()
        .unwrap_err()
        .to_string()
        .contains("key"));
    assert!(f.u.read_staged().is_err())
}
#[test]
fn download_progress() {
    for total in [1000, -1] {
        let mut got = vec![];
        {
            let mut r = ProgressReader::new(std::io::Cursor::new(vec![0; 1000]), total, |n, t| {
                got.push((n, t))
            });
            let mut b = [0; 7];
            while r.read(&mut b).unwrap() > 0 {}
        }
        if total == 1000 {
            assert_eq!(got.len(), 101);
            assert_eq!(got[0], (0, 1000));
            assert_eq!(got[100], (1000, 1000));
        } else {
            assert_eq!(got, [(0, -1)])
        }
    }
}
#[cfg(target_os = "macos")]
#[test]
fn mac_os_stages_the_app_bundle_and_swaps_it_whole() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("Switchboard.app");
    let bin = src.join("Contents/MacOS/switchboard");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::write(&bin, "new").unwrap();
    let z = d.path().join("app.zip");
    assert!(std::process::Command::new("ditto")
        .args(["-c", "-k", "--keepParent"])
        .arg(src)
        .arg(&z)
        .status()
        .unwrap()
        .success());
    let f = fixture(
        "0.1.0",
        "v0.2.0",
        "darwin",
        BTreeMap::from([(
            "Switchboard-macos-universal.zip".into(),
            fs::read(z).unwrap(),
        )]),
        |_| {},
    );
    f.u.check_and_stage().unwrap();
    let root = d.path().join("installed/Switchboard.app");
    fs::create_dir_all(root.join("Contents/MacOS")).unwrap();
    fs::write(root.join("Contents/MacOS/switchboard"), "old").unwrap();
    fs::write(root.join("Contents/stale"), "").unwrap();
    assert!(f.u.install_staged(&root).unwrap());
    assert_eq!(
        fs::read(root.join("Contents/MacOS/switchboard")).unwrap(),
        b"new"
    );
    assert!(!root.join("Contents/stale").exists())
}
