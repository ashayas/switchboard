//! Port of helper.go: locating, uploading, verifying, and connecting to the remote
//! `switchboard-hostd` helper binary on SSH and Docker hosts.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use sb_core::types::HostConfig;
use sb_hosts::{Cmd, Ctx, Host, State};
use sha2::{Digest, Sha256};

/// Go's `hostd.IdleKill` (hostd/server.go).
pub const DEFAULT_IDLE_KILL: Duration = Duration::from_secs(24 * 3600);

/// Go's `helperName(goos, arch)`.
pub fn helper_name(goos: &str, arch: &str) -> String {
    format!("switchboard-hostd-{goos}-{arch}")
}

/// Go's `hostd.BuildOf(binary)`: first 8 bytes of SHA-256 in hex.
pub fn build_of(binary: &[u8]) -> String {
    let sum = Sha256::digest(binary);
    hex::encode(&sum[..8])
}

/// Go's `helperBinary(goos, arch)`: reads from `SWITCHBOARD_HOSTD_DIR` if set.
/// (Bundled cross-compiled helper binaries are not embedded yet in the Rust build.)
pub fn helper_binary(goos: &str, arch: &str) -> anyhow::Result<Vec<u8>> {
    let name = helper_name(goos, arch);
    if let Ok(dir) = std::env::var("SWITCHBOARD_HOSTD_DIR") {
        if !dir.is_empty() {
            return std::fs::read(Path::new(&dir).join(&name)).map_err(Into::into);
        }
    }
    anyhow::bail!(
        "this Switchboard has no helper for {goos}/{arch}; set the host to plain ssh in Settings > Hosts"
    )
}

/// Go's `helperBundled()`.
pub fn helper_bundled() -> bool {
    let Ok(dir) = std::env::var("SWITCHBOARD_HOSTD_DIR") else {
        return false;
    };
    if dir.is_empty() {
        return false;
    }
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return false;
    };
    rd.filter_map(|e| e.ok()).any(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|n| n.starts_with("switchboard-hostd-"))
    })
}

/// Go's `(c HostConfig) quietLimit()`.
pub fn quiet_limit(c: &HostConfig) -> Duration {
    if c.quiet_hours > 0 {
        Duration::from_secs(c.quiet_hours as u64 * 3600)
    } else {
        DEFAULT_IDLE_KILL
    }
}

/// Go's `installHelper(ctx, base)`: ensures the helper binary matching the remote OS/arch
/// is installed under `<info.Data>/switchboard/hostd/<build>/switchboard-hostd` and
/// verifies its SHA-256 checksum. Returns `(exe, dir)`.
pub fn install_helper(ctx: &Ctx, base: &dyn Host, is_docker: bool) -> anyhow::Result<(String, String)> {
    let info = base.info(ctx)?;
    let bin = helper_binary(&info.os, &info.arch)?;
    let want = hex::encode(Sha256::digest(&bin));
    let dir = format!("{}/switchboard/hostd/{}", info.data, build_of(&bin));
    let exe = format!("{dir}/switchboard-hostd");

    let check = || -> String {
        let out = sb_hosts::output(
            ctx,
            base,
            Cmd {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    r#"[ -x "$1" ] || exit 0; (sha256sum "$1" 2>/dev/null || shasum -a 256 "$1") | cut -d' ' -f1"#.into(),
                    "sh".into(),
                    exe.clone(),
                ],
                ..Default::default()
            },
        );
        match out {
            Ok(b) => String::from_utf8_lossy(&b).trim().to_string(),
            Err(_) => String::new(),
        }
    };

    if check() == want {
        return Ok((exe, dir));
    }
    base.mkdir_all(ctx, &dir, 0o700)
        .map_err(|e| anyhow::anyhow!("make the helper folder: {e}"))?;
    let copy_res = if is_docker {
        base.write_file(ctx, &exe, &bin, 0o755).map_err(anyhow::Error::from)
    } else {
        upload_resumable(&Ctx::background(), base, &exe, &bin, 1 << 20)
    };
    copy_res.map_err(|e| anyhow::anyhow!("copy the helper: {e}"))?;
    if check() != want {
        let _ = base.remove(&Ctx::background(), &exe);
        anyhow::bail!("the helper copied to {exe} does not match its checksum");
    }
    Ok((exe, dir))
}

/// Go's `uploadResumable(ctx, base, path, data, chunk)`: uploads `data` in chunks to
/// `<path>.part`, resuming from an existing partial file when valid, then `chmod 755` + atomic `mv`.
pub fn upload_resumable(ctx: &Ctx, base: &dyn Host, path: &str, data: &[u8], chunk: usize) -> anyhow::Result<()> {
    let chunk = chunk.max(1);
    let part = format!("{path}.part");
    let mut off = 0usize;
    if let Ok(st) = base.stat(ctx, &part) {
        if !st.dir && st.size >= 0 && (st.size as usize) <= data.len() {
            off = st.size as usize;
        } else {
            let _ = base.remove(ctx, &part);
        }
    }
    while off < data.len() {
        let n = chunk.min(data.len() - off);
        let cctx = ctx.with_timeout(Duration::from_secs(5 * 60));
        base.append(&cctx, &part, &data[off..off + n])?;
        off += n;
    }
    let out = sb_hosts::output(
        ctx,
        base,
        Cmd {
            argv: vec![
                "sh".into(),
                "-c".into(),
                r#"chmod 755 "$1" && mv -f "$1" "$2""#.into(),
                "sh".into(),
                part,
                path.to_string(),
            ],
            ..Default::default()
        },
    );
    match out {
        Ok(_) => Ok(()),
        Err(e) => anyhow::bail!("{e}"),
    }
}

/// Go's `cmdPipe`: a bidirectional stdio pipe to a child process with bounded close grace.
pub struct CmdPipe {
    child: Child,
    stdout: ChildStdout,
    stdin: Option<ChildStdin>,
}

impl Read for CmdPipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stdout.read(buf)
    }
}

impl Write for CmdPipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.stdin.as_mut() {
            Some(s) => s.write(buf),
            None => Err(io::Error::new(io::ErrorKind::BrokenPipe, "stdin closed")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.stdin.as_mut() {
            Some(s) => s.flush(),
            None => Ok(()),
        }
    }
}

impl CmdPipe {
    pub fn close(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

/// Go's `startPipe(argv)`.
pub fn start_pipe(argv: &[String]) -> io::Result<CmdPipe> {
    if argv.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty argv"));
    }
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn()?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().ok_or_else(|| io::Error::other("missing stdout"))?;
    Ok(CmdPipe { child, stdout, stdin })
}

/// Go's `waitConnected(ctx, h)`: polls `h.state()` every 100ms until `State::Connected`
/// or `ctx` expires/cancels.
pub fn wait_connected(ctx: &Ctx, h: &dyn Host, last_error: impl Fn() -> String) -> anyhow::Result<()> {
    while h.state() != State::Connected {
        if let Some(err) = ctx.err() {
            let last = last_error();
            if !last.is_empty() {
                anyhow::bail!("{last}");
            }
            return Err(err.into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_hosts::Local;

    #[test]
    fn helper_name_and_quiet_limit() {
        assert_eq!(helper_name("linux", "amd64"), "switchboard-hostd-linux-amd64");
        assert_eq!(quiet_limit(&HostConfig::default()), DEFAULT_IDLE_KILL);
        assert_eq!(
            quiet_limit(&HostConfig { quiet_hours: 6, ..Default::default() }),
            Duration::from_secs(6 * 3600)
        );
    }

    #[test]
    fn upload_resumable_creates_and_resumes() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("bin");
        let target_s = target.to_string_lossy().into_owned();
        let part = dir.path().join("bin.part");
        let data = b"hello resumable helper binary payload!";
        // Pre-seed a partial upload of the first 10 bytes.
        std::fs::write(&part, &data[..10]).unwrap();
        upload_resumable(&Ctx::background(), &Local::default(), &target_s, data, 7).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), data);
        assert!(!part.exists());
    }

    #[test]
    fn start_pipe_round_trip() {
        let mut p = start_pipe(&["cat".into()]).unwrap();
        p.write_all(b"ping\n").unwrap();
        p.flush().unwrap();
        let mut buf = [0u8; 5];
        p.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping\n");
        p.close();
    }

    #[test]
    fn wait_connected_local_succeeds() {
        wait_connected(&Ctx::background(), &Local::default(), String::new).unwrap();
    }
}
