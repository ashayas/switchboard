//! Cross-platform OS helpers ported from `hostd/sys_unix.go`, `hostd/sys_windows.go`,
//! and Linux/macOS process & filesystem utilities in `hostd/server.go`.

use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

/// Error returned when an exclusive directory lock is already held by another daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockBusy;

/// RAII handle holding an advisory lock on `daemon.lock`. Dropping closes the file descriptor
/// and releases the `flock` lock.
pub struct LockFile {
    _file: File,
}

#[cfg(unix)]
pub fn umask(mask: u32) -> u32 {
    unsafe { libc::umask(mask as libc::mode_t) as u32 }
}

#[cfg(not(unix))]
pub fn umask(_mask: u32) -> u32 {
    0
}

#[cfg(unix)]
pub fn new_session(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
pub fn new_session(_cmd: &mut Command) {}

#[cfg(unix)]
pub fn ignore_hup() {
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }
}

#[cfg(not(unix))]
pub fn ignore_hup() {}

#[cfg(unix)]
pub fn lock_dir(path: &Path) -> Result<Option<LockFile>, LockBusy> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    let file = match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .open(path)
    {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = io::Error::last_os_error();
        let raw = err.raw_os_error();
        if raw == Some(libc::EWOULDBLOCK) || raw == Some(libc::EAGAIN) {
            return Err(LockBusy);
        }
        return Ok(None);
    }
    Ok(Some(LockFile { _file: file }))
}

#[cfg(not(unix))]
pub fn lock_dir(_path: &Path) -> Result<Option<LockFile>, LockBusy> {
    Ok(None)
}

#[cfg(unix)]
pub fn owned_by_me(meta: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == unsafe { libc::getuid() }
}

#[cfg(not(unix))]
pub fn owned_by_me(_meta: &Metadata) -> bool {
    true
}

#[cfg(unix)]
pub fn mode_perm(meta: &Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;
    meta.mode() & 0o777
}

#[cfg(not(unix))]
pub fn mode_perm(_meta: &Metadata) -> u32 {
    0o700
}

#[cfg(unix)]
pub fn is_executable(meta: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    !meta.is_dir() && (meta.mode() & 0o111) != 0
}

#[cfg(not(unix))]
pub fn is_executable(meta: &Metadata) -> bool {
    !meta.is_dir()
}

#[cfg(unix)]
pub fn current_uid() -> u32 {
    unsafe { libc::getuid() }
}

#[cfg(not(unix))]
pub fn current_uid() -> u32 {
    0
}

#[cfg(unix)]
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
pub fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
pub fn mkdir_all_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().recursive(true).mode(mode).create(path)
}

#[cfg(not(unix))]
pub fn mkdir_all_mode(path: &Path, _mode: u32) -> io::Result<()> {
    fs::create_dir_all(path)
}

pub fn set_modified(path: &Path, mtime: SystemTime) -> io::Result<()> {
    let f = fs::OpenOptions::new().write(true).open(path)?;
    f.set_modified(mtime)
}

/// Go `os.UserHomeDir()` equivalent: respects `HOME` on Unix (including tests).
pub fn user_home_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(not(unix))]
    {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

/// Matches Go's `Local.Info` `Data` field per platform.
pub fn user_data_dir(home: &str) -> String {
    #[cfg(target_os = "linux")]
    {
        if let Ok(d) = std::env::var("XDG_DATA_HOME") {
            if Path::new(&d).is_absolute() {
                return d;
            }
        }
        return Path::new(home)
            .join(".local")
            .join("share")
            .to_string_lossy()
            .into_owned();
    }
    #[cfg(target_os = "macos")]
    {
        return Path::new(home)
            .join("Library")
            .join("Application Support")
            .to_string_lossy()
            .into_owned();
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        std::env::var("APPDATA").unwrap_or_else(|_| home.to_string())
    }
}

/// Go `runtime.GOOS` string for wire compatibility.
pub fn go_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// Go `runtime.GOARCH` string for wire compatibility.
pub fn go_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        other => other,
    }
}

/// Go `outsideLogin()`: on Linux, run the daemon inside a transient systemd user scope when
/// `systemd-run --user --scope` works, so the daemon outlives the SSH login session.
#[cfg(target_os = "linux")]
pub fn outside_login() -> Vec<String> {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let Some(run) = look_path("systemd-run") else {
        return Vec::new();
    };
    let prefix = vec![
        run,
        "--user".into(),
        "--scope".into(),
        "--quiet".into(),
        "--collect".into(),
        "--".into(),
    ];
    let mut cmd = Command::new(&prefix[0]);
    cmd.args(&prefix[1..])
        .arg("true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                if st.success() {
                    return prefix;
                }
                return Vec::new();
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Vec::new();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return Vec::new(),
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn outside_login() -> Vec<String> {
    Vec::new()
}

/// Locate an executable by name in `PATH` (Go `exec.LookPath` subset).
pub fn look_path(name: &str) -> Option<String> {
    if name.contains(std::path::MAIN_SEPARATOR) {
        let p = Path::new(name);
        if let Ok(meta) = fs::metadata(p) {
            if is_executable(&meta) {
                return Some(name.to_string());
            }
        }
        return None;
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let cand = dir.join(name);
        if let Ok(meta) = fs::metadata(&cand) {
            if is_executable(&meta) {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// Convert `sb_sys::Load` to `sb_hosts::Load`.
pub fn load_to_host(l: sb_sys::Load) -> sb_hosts::Load {
    sb_hosts::Load {
        load1: l.load1,
        load5: l.load5,
        load15: l.load15,
        cores: l.cores as i32,
        mem_free: l.mem_free,
        pressure: l.pressure,
        swap: l.swap,
        by_cpu: l.by_cpu,
        cpu_busy: l.cpu_busy,
    }
}

/// Convert `sb_sys::Usage` to `sb_hosts::Usage`.
pub fn usage_to_host(u: sb_sys::Usage) -> sb_hosts::Usage {
    sb_hosts::Usage {
        cpu: u.cpu,
        rss: u.rss,
        top: u.top,
    }
}

/// Kill a process tree using `sb_sys` on Unix, or fallback `Child::kill` semantics on Windows.
#[cfg(unix)]
pub fn kill_tree(pid: u32) {
    sb_sys::kill_tree(pid);
}

#[cfg(not(unix))]
pub fn kill_tree(_pid: u32) {}

/// Start a child process in its own process group (and nice +10 if `low`) on Unix.
#[cfg(unix)]
pub fn start_process(cmd: &mut Command, low: bool) -> io::Result<std::process::Child> {
    sb_sys::start_process(cmd, low)
}

#[cfg(not(unix))]
pub fn start_process(cmd: &mut Command, _low: bool) -> io::Result<std::process::Child> {
    cmd.spawn()
}
