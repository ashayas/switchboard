use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
pub const REPO: &str = "nullentropy/switchboard";
const RELEASE_KEY_BASE64: &str = "w1mD7mzGke1WGpcjs8mrlzmLtxC/z5j5eryHQhK3XSM=";
/// The release signing key; empty when it does not decode to an Ed25519 key.
pub fn release_key() -> Vec<u8> {
    use base64::Engine;
    match base64::engine::general_purpose::STANDARD.decode(RELEASE_KEY_BASE64) {
        Ok(b) if b.len() == 32 => b,
        _ => Vec::new(),
    }
}
pub fn parse_tag(s: &str) -> Option<[u64; 3]> {
    let s = s.trim().strip_prefix('v').unwrap_or(s.trim());
    let v: Vec<_> = s.split('.').collect();
    if v.len() != 3 {
        return None;
    }
    Some([v[0].parse().ok()?, v[1].parse().ok()?, v[2].parse().ok()?])
}
pub fn newer_tag(cur: &str, next: &str) -> bool {
    match (parse_tag(cur), parse_tag(next)) {
        (Some(a), Some(b)) => b > a,
        _ => false,
    }
}
pub fn asset_for(os: &str, arch: &str) -> Result<String> {
    Ok(match (os, arch) {
        ("darwin", _) => "Switchboard-macos-universal.zip".into(),
        ("linux", "amd64" | "arm64") => format!("Switchboard-linux-{arch}.tar.gz"),
        ("windows", "amd64") => "Switchboard-windows-amd64.zip".into(),
        _ => anyhow::bail!("no release file for {os}/{arch}"),
    })
}
#[derive(Serialize, Deserialize, Debug)]
pub struct Staged {
    pub tag: String,
    pub payload: PathBuf,
}
pub struct Updater {
    pub version: String,
    pub goos: String,
    pub goarch: String,
    pub dir: PathBuf,
    pub api: String,
    pub dl: String,
    pub client: reqwest::blocking::Client,
    pub key: Vec<u8>,
    pub progress: Option<Box<dyn Fn(&str, i64, i64) + Send + Sync>>,
}
impl Updater {
    pub fn new(version: &str, dir: impl Into<PathBuf>) -> Self {
        Self {
            version: version.into(),
            goos: if cfg!(target_os = "macos") {
                "darwin"
            } else {
                std::env::consts::OS
            }
            .into(),
            goarch: match std::env::consts::ARCH {
                "aarch64" => "arm64",
                "x86_64" => "amd64",
                "x86" => "386",
                other => other,
            }
            .into(),
            dir: dir.into(),
            api: "https://api.github.com".into(),
            dl: "https://github.com".into(),
            client: reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(600))
                .build()
                .unwrap(),
            key: release_key(),
            progress: None,
        }
    }
    fn get(&self, url: &str) -> Result<reqwest::blocking::Response> {
        let resp = self
            .client
            .get(url)
            .header("User-Agent", "switchboard-updater")
            .send()?;
        let status = resp.status();
        if status != reqwest::StatusCode::OK {
            anyhow::bail!(
                "the release server answered {} {} for {url}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            );
        }
        Ok(resp)
    }
    pub fn latest_tag(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct Latest {
            #[serde(default)]
            tag_name: String,
        }
        let body = self
            .get(&format!("{}/repos/{REPO}/releases/latest", self.api))?
            .bytes()?;
        let r: Latest = serde_json::from_slice(&body).context("read the latest release")?;
        Ok(r.tag_name)
    }
    pub fn read_staged(&self) -> Result<Staged> {
        Ok(serde_json::from_slice(&fs::read(
            self.dir.join("staged.json"),
        )?)?)
    }
    pub fn ready_tag(&self) -> String {
        self.read_staged()
            .ok()
            .filter(|s| newer_tag(&self.version, &s.tag))
            .map(|s| s.tag)
            .unwrap_or_default()
    }
    pub fn check_and_stage(&self) -> Result<String> {
        if parse_tag(&self.version).is_none() {
            return Ok(String::new());
        }
        let asset = asset_for(&self.goos, &self.goarch)?;
        let tag = self.latest_tag()?;
        if !newer_tag(&self.version, &tag) {
            return Ok(String::new());
        }
        ensure!(
            self.key.len() == 32,
            "this build has no release signing key, so it cannot check {tag}; install it with install.sh"
        );
        if let Ok(s) = self.read_staged() {
            if s.tag == tag && s.payload.exists() {
                return Ok(tag);
            }
        }
        remove(&self.dir)?;
        fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        }
        let stage = (|| -> Result<PathBuf> {
            for name in [&asset, "SHA256SUMS", "SHA256SUMS.sig"] {
                let got = self.get(&format!(
                    "{}/{REPO}/releases/download/{tag}/{name}",
                    self.dl
                ));
                let mut response = if name == "SHA256SUMS.sig" {
                    got.with_context(|| {
                        format!("release {tag} has no signature (SHA256SUMS.sig), so it was not installed")
                    })?
                } else {
                    got?
                };
                let mut file = fs::File::create(self.dir.join(name))?;
                if name == &asset {
                    let total = response.content_length().map(|x| x as i64).unwrap_or(-1);
                    let mut reader = ProgressReader::new(&mut response, total, |n, t| {
                        if let Some(p) = &self.progress {
                            p(&tag, n, t)
                        }
                    });
                    io::copy(&mut reader, &mut file)?;
                } else {
                    io::copy(&mut response, &mut file)?;
                }
            }
            verify_signature(&self.dir, &self.key)?;
            verify_sum(&self.dir, &asset)?;
            let payload = match self.goos.as_str() {
                "darwin" => {
                    ensure!(
                        std::process::Command::new("ditto")
                            .args(["-x", "-k"])
                            .arg(self.dir.join(&asset))
                            .arg(&self.dir)
                            .status()?
                            .success(),
                        "unpack {asset}: ditto failed"
                    );
                    self.dir.join("Switchboard.app")
                }
                "windows" => {
                    let p = self.dir.join("Switchboard.exe");
                    unzip_one(&self.dir.join(&asset), "Switchboard.exe", &p)?;
                    p
                }
                _ => {
                    let p = self.dir.join("switchboard");
                    untar_one(&self.dir.join(&asset), "bin/switchboard", &p)?;
                    p
                }
            };
            Ok(payload)
        })();
        let payload = match stage {
            Ok(p) => p,
            Err(e) => {
                let _ = remove(&self.dir);
                return Err(e);
            }
        };
        self.write_staged(&Staged {
            tag: tag.clone(),
            payload,
        })?;
        Ok(tag)
    }
    fn write_staged(&self, s: &Staged) -> Result<()> {
        let mut o = fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        o.open(self.dir.join("staged.json"))?
            .write_all(&serde_json::to_vec(s)?)?;
        Ok(())
    }
    pub fn install_staged(&self, root: &Path) -> Result<bool> {
        let Ok(s) = self.read_staged() else {
            return Ok(false);
        };
        if !newer_tag(&self.version, &s.tag) {
            remove(&self.dir)?;
            return Ok(false);
        }
        ensure!(
            s.payload.to_string_lossy().ends_with(".app")
                == root.to_string_lossy().ends_with(".app"),
            "{} is not an installed release; reinstall with install.sh",
            root.display()
        );
        swap_install(root, &s.payload)?;
        let _ = remove(&self.dir);
        Ok(true)
    }
    pub fn at_launch(&self, off: bool, root: &Path) -> Result<bool> {
        let _ = remove(&old_path(root));
        if off {
            Ok(false)
        } else {
            self.install_staged(root)
        }
    }
}
pub struct ProgressReader<R, F> {
    pub reader: R,
    pub got: i64,
    pub total: i64,
    pub pct: i64,
    pub report: F,
}
impl<R, F: FnMut(i64, i64)> ProgressReader<R, F> {
    pub fn new(reader: R, total: i64, mut report: F) -> Self {
        let total = if total <= 0 { -1 } else { total };
        report(0, total);
        Self {
            reader,
            got: 0,
            total,
            pct: 0,
            report,
        }
    }
}
impl<R: Read, F: FnMut(i64, i64)> Read for ProgressReader<R, F> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.reader.read(b)?;
        self.got += n as i64;
        if self.total > 0 && n > 0 {
            let pct = (self.got * 100 / self.total).min(100);
            if pct != self.pct {
                self.pct = pct;
                (self.report)(self.got, self.total)
            }
        }
        Ok(n)
    }
}
pub fn verify_signature(dir: &Path, key: &[u8]) -> Result<()> {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let sums = fs::read(dir.join("SHA256SUMS"))?;
    let sig = fs::read(dir.join("SHA256SUMS.sig"))?;
    let ok = <&[u8; 32]>::try_from(key)
        .ok()
        .and_then(|k| VerifyingKey::from_bytes(k).ok())
        .zip(Signature::from_slice(&sig).ok())
        .is_some_and(|(k, sig)| k.verify(&sums, &sig).is_ok());
    ensure!(
        ok,
        "SHA256SUMS does not match its signature, so the release was not installed"
    );
    Ok(())
}
pub fn verify_sum(dir: &Path, asset: &str) -> Result<()> {
    let sums = fs::read_to_string(dir.join("SHA256SUMS"))?;
    let mut want = None;
    for line in sums.lines() {
        let v: Vec<_> = line.split_whitespace().collect();
        if v.len() == 2 && v[1].strip_prefix('*').unwrap_or(v[1]) == asset {
            want = Some(v[0])
        }
    }
    let want = want.with_context(|| format!("the release has no checksum for {asset}"))?;
    let mut h = Sha256::new();
    io::copy(&mut fs::File::open(dir.join(asset))?, &mut h)?;
    ensure!(
        hex::encode(h.finalize()) == want,
        "{asset} does not match its checksum"
    );
    Ok(())
}
fn write_exec(dst: &Path, r: &mut impl Read) -> Result<()> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o755);
    }
    let mut f = o.open(dst)?;
    io::copy(r, &mut f)?;
    f.flush()?;
    Ok(())
}
fn base(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}
pub fn untar_one(src: &Path, name: &str, dst: &Path) -> Result<()> {
    let mut a = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(src)?));
    for e in a.entries()? {
        let mut e = e?;
        let path = e.path()?;
        let path_str = path.to_string_lossy();
        if e.header().entry_type().is_file()
            && path_str.strip_prefix("./").unwrap_or(&path_str) == name
        {
            return write_exec(dst, &mut e);
        }
    }
    anyhow::bail!("{} has no {name}", base(src))
}
pub fn unzip_one(src: &Path, name: &str, dst: &Path) -> Result<()> {
    let mut a = zip::ZipArchive::new(fs::File::open(src)?)?;
    let mut entry = match a.by_name(name) {
        Ok(e) => e,
        Err(zip::result::ZipError::FileNotFound) => {
            anyhow::bail!("{} has no {name}", base(src))
        }
        Err(e) => return Err(e.into()),
    };
    write_exec(dst, &mut entry)
}
fn remove(p: &Path) -> io::Result<()> {
    match fs::symlink_metadata(p) {
        Ok(m) => {
            if m.is_dir() {
                fs::remove_dir_all(p)
            } else {
                fs::remove_file(p)
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
fn old_path(root: &Path) -> PathBuf {
    let mut s = root.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}
pub fn swap_install(root: &Path, src: &Path) -> Result<()> {
    let old = old_path(root);
    let _ = remove(&old);
    fs::rename(root, &old).with_context(|| format!("cannot replace {}", root.display()))?;
    let moved = (|| -> Result<()> {
        if fs::rename(src, root).is_ok() {
            return Ok(());
        }
        fs::metadata(src)?;
        #[cfg(target_os = "macos")]
        {
            ensure!(
                std::process::Command::new("ditto")
                    .arg(src)
                    .arg(root)
                    .status()?
                    .success(),
                "ditto failed"
            );
            return Ok(());
        }
        #[cfg(not(target_os = "macos"))]
        write_exec(root, &mut fs::File::open(src)?)
    })();
    if let Err(e) = moved {
        let _ = remove(root);
        if let Err(back) = fs::rename(&old, root) {
            anyhow::bail!(
                "update failed ({e:#}) and {} could not be put back: {back}",
                root.display()
            );
        }
        return Err(e);
    }
    // On Windows the running exe cannot be deleted; at_launch removes it next time.
    let _ = remove(&old);
    Ok(())
}
pub fn install_root() -> Result<(PathBuf, PathBuf)> {
    let exe = fs::canonicalize(std::env::current_exe()?)?;
    if cfg!(target_os = "macos") {
        if let Some(root) = exe.ancestors().nth(3) {
            if root.extension() == Some(std::ffi::OsStr::new("app")) {
                return Ok((root.into(), exe));
            }
        }
    }
    Ok((exe.clone(), exe))
}
