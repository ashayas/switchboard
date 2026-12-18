use parking_lot::Mutex;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
pub const STARTED_FILE_ENV: &str = "SWITCHBOARD_STARTED_FILE";
pub fn data_dir() -> io::Result<PathBuf> {
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home directory"))
    };
    #[cfg(target_os = "macos")]
    return Ok(home()?.join("Library/Application Support"));
    #[cfg(target_os = "linux")]
    {
        if let Some(p) = std::env::var_os("XDG_DATA_HOME") {
            if Path::new(&p).is_absolute() {
                return Ok(p.into());
            }
        }
        return Ok(home()?.join(".local/share"));
    }
    #[cfg(target_os = "windows")]
    return std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no APPDATA"));
}
#[cfg(unix)]
pub fn lock_file(path: impl AsRef<Path>, wait: Duration) -> io::Result<File> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    let deadline = Instant::now() + wait;
    loop {
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            break;
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::WouldBlock || Instant::now() >= deadline {
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if f.set_len(0).is_ok() {
        let _ = writeln!(f, "{}", std::process::id());
    }
    Ok(f)
}
pub fn open_log(path: impl AsRef<Path>, own_dir: bool) -> io::Result<File> {
    let p = path.as_ref();
    let dir = p.parent().unwrap();
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if own_dir {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?
        }
    }
    if fs::metadata(p).map(|s| s.len() > 8 << 20).unwrap_or(false) {
        let _ = fs::rename(p, format!("{}.1", p.display()));
    }
    let f = OpenOptions::new().append(true).create(true).open(p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(f)
}
pub fn log_path() -> PathBuf {
    let h = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    #[cfg(target_os = "macos")]
    return h.join("Library/Logs/Switchboard.log");
    #[cfg(not(target_os = "macos"))]
    return std::env::var_os("XDG_CACHE_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| h.join(".cache"))
        .join("switchboard/switchboard.log");
}
#[cfg(unix)]
pub fn log_to_file() -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    let p = log_path();
    let f = open_log(&p, !cfg!(target_os = "macos"))?;
    unsafe {
        libc::dup2(f.as_raw_fd(), 1);
        libc::dup2(f.as_raw_fd(), 2);
    }
    Ok(p)
}
#[cfg(unix)]
pub fn login_path(shell: &str) -> String {
    login_path_timeout(shell, Duration::from_secs(5))
}
#[cfg(unix)]
pub fn login_path_timeout(shell: &str, timeout: Duration) -> String {
    use std::process::Stdio;
    let mut cmd = sb_sys::command(
        shell,
        &[
            "-ilc",
            "printf '__switchboard_path__%s__switchboard_path__' \"$PATH\"",
        ],
    );
    cmd.stdout(Stdio::piped()).stderr(Stdio::null());
    let Ok(mut c) = sb_sys::start_process(&mut cmd, false) else {
        return String::new();
    };
    let mut stdout = c.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        let _ = tx.send(s);
    });
    let deadline = Instant::now() + timeout;
    loop {
        match c.try_wait() {
            Ok(Some(s)) => {
                if !s.success() {
                    let _ = rx.recv_timeout(Duration::from_millis(100));
                    return String::new();
                }
                break;
            }
            Err(_) => return String::new(),
            _ => {}
        }
        if Instant::now() >= deadline {
            unsafe {
                libc::kill(-(c.id() as i32), libc::SIGKILL);
            }
            let _ = c.wait();
            let _ = rx.recv_timeout(Duration::from_secs(1));
            return String::new();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let s = rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
    let parts: Vec<_> = s.split("__switchboard_path__").collect();
    if parts.len() >= 3 {
        parts[parts.len() - 2].into()
    } else {
        String::new()
    }
}
#[cfg(unix)]
pub fn use_path_from_login_shell(fallback: &str) {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_owned());
    let p = login_path(&shell);
    if !p.is_empty() {
        std::env::set_var("PATH", p);
    }
}
pub fn report_started() -> io::Result<()> {
    if let Some(p) = std::env::var_os(STARTED_FILE_ENV) {
        std::env::remove_var(STARTED_FILE_ENV);
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(p)?
            .write_all(std::process::id().to_string().as_bytes())?;
    }
    Ok(())
}
pub fn file_names_pid(path: impl AsRef<Path>, pid: u32) -> bool {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        == Some(pid)
}
#[cfg(unix)]
pub fn relaunch_with(
    exe: &Path,
    args: &[String],
    lock: Option<File>,
    wait: Duration,
    exit: impl FnOnce(i32),
) -> anyhow::Result<()> {
    use std::os::unix::{fs::OpenOptionsExt, process::CommandExt};
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let p = std::env::temp_dir().join(format!(
        "switchboard-started-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&p)?;
    struct Remove(PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _remove = Remove(p.clone());
    drop(lock);
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args).env(STARTED_FILE_ENV, &p);
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + wait;
    loop {
        if let Some(s) = child.try_wait()? {
            anyhow::bail!("the new copy quit as it started ({s})")
        }
        if file_names_pid(&p, child.id()) || Instant::now() >= deadline {
            exit(0);
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
#[cfg(unix)]
pub fn relaunch(exe: &Path, args: &[String], lock: Option<File>) -> anyhow::Result<()> {
    relaunch_with(exe, args, lock, Duration::from_secs(60), |c| {
        std::process::exit(c)
    })
}
type Handler = Arc<dyn Fn(String) + Send + Sync>;
#[derive(Default)]
struct URLs {
    handler: Option<Handler>,
    waiting: Vec<String>,
}
static URLS: OnceLock<Mutex<URLs>> = OnceLock::new();
pub fn on_open_url(f: Handler) {
    let pending = {
        let mut u = URLS.get_or_init(Default::default).lock();
        u.handler = Some(f.clone());
        std::mem::take(&mut u.waiting)
    };
    for s in pending {
        f(s)
    }
}
pub fn opened_url(s: String) {
    let f = {
        let mut u = URLS.get_or_init(Default::default).lock();
        if u.handler.is_none() {
            u.waiting.push(s.clone())
        }
        u.handler.clone()
    };
    if let Some(f) = f {
        f(s)
    }
}
/// Implemented by the application on its UI thread. No caution types cross this boundary.
pub trait NativePlatform: Send + Sync {
    fn listen_for_urls(&self, scheme: &str) -> anyhow::Result<()>;
    fn notify(&self, title: &str, body: &str);
    fn set_dock_icon(&self, png: &[u8]);
    fn file_dialog(&self, kind: DialogKind, title: &str, name: &str) -> anyhow::Result<String>;
    fn shift_held(&self) -> bool;
    fn window_shot(&self) -> anyhow::Result<Vec<u8>>;
    fn copy_image(&self, png: &[u8]) -> anyhow::Result<()>;
    fn reduce_motion(&self) -> bool;
    fn prepare_app(&self);
}
#[derive(Clone, Copy)]
pub enum DialogKind {
    OpenFile,
    SaveFile,
    OpenFolder,
}
static NATIVE: OnceLock<Arc<dyn NativePlatform>> = OnceLock::new();
pub fn set_native(n: Arc<dyn NativePlatform>) -> Result<(), Arc<dyn NativePlatform>> {
    NATIVE.set(n)
}
fn native() -> anyhow::Result<&'static Arc<dyn NativePlatform>> {
    NATIVE
        .get()
        .ok_or_else(|| anyhow::anyhow!("native platform adapter not installed"))
}
pub fn desktop_quote(s: &str) -> String {
    if !s.contains([' ', '\t', '"', '\'', '\\', '$', '`']) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str(r"\\\\"),
            '"' => out.push_str(r#"\\""#),
            '`' => out.push_str(r"\\`"),
            '$' => out.push_str(r"\\$"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

pub fn with_default_app(list: &str, mime: &str, desktop: &str) -> String {
    let mut lines: Vec<String> = if list.is_empty() {
        Vec::new()
    } else {
        list.trim_end_matches('\n')
            .split('\n')
            .map(str::to_owned)
            .collect()
    };
    let mut section = String::new();
    let mut at: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if t.starts_with('[') {
            section = t.to_owned();
            if t == "[Default Applications]" {
                at = Some(i);
            }
            continue;
        }
        if section == "[Default Applications]" {
            if let Some((k, _)) = t.split_once('=') {
                if k.trim() == mime {
                    lines[i] = format!("{mime}={desktop}");
                    return format!("{}\n", lines.join("\n"));
                }
            }
        }
    }
    match at {
        None => {
            lines.push("[Default Applications]".into());
            lines.push(format!("{mime}={desktop}"));
        }
        Some(idx) => {
            lines.insert(idx + 1, format!("{mime}={desktop}"));
        }
    }
    format!("{}\n", lines.join("\n"))
}

pub fn listen_for_urls(s: &str) -> anyhow::Result<()> {
    if let Ok(n) = native() {
        return n.listen_for_urls(s);
    }
    #[cfg(target_os = "linux")]
    {
        let exe = std::env::current_exe()?;
        let data = data_dir()?;
        let name = format!("switchboard-{s}.desktop");
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName=Switchboard\nExec={} %u\nNoDisplay=true\nMimeType=x-scheme-handler/{s};\n",
            desktop_quote(&exe.to_string_lossy())
        );
        let path = data.join("applications").join(&name);
        if fs::read_to_string(&path).ok().as_deref() != Some(entry.as_str()) {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, entry)?;
        }
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|p| !p.is_empty() && Path::new(p).is_absolute())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config directory"))?;
        let list = config.join("mimeapps.list");
        let old = match fs::read_to_string(&list) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let updated = with_default_app(&old, &format!("x-scheme-handler/{s}"), &name);
        if updated != old {
            fs::create_dir_all(&config)?;
            fs::write(&list, updated)?;
        }
        return Ok(());
    }
    #[cfg(not(target_os = "linux"))]
    native()?.listen_for_urls(s)
}
pub fn notify(t: &str, b: &str) {
    if let Ok(n) = native() {
        n.notify(t, b)
    }
}
pub fn set_dock_icon(png: &[u8]) {
    if !png.is_empty() {
        if let Ok(n) = native() {
            n.set_dock_icon(png)
        }
    }
}
#[cfg(target_os = "macos")]
fn macos_osascript_dialog(script: &str, args: &[&str]) -> anyhow::Result<String> {
    let mut cmd = std::process::Command::new("/usr/bin/osascript");
    cmd.arg("-e").arg("on run argv");
    cmd.arg("-e").arg(script);
    cmd.arg("-e").arg("end run");
    cmd.arg("--");
    for a in args {
        cmd.arg(a);
    }
    let out = cmd.output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        // macOS AppleScript error -128 is "User canceled" (same as Go returning ("", nil)).
        if err.contains("-128") || err.contains("User canceled") {
            return Ok(String::new());
        }
        anyhow::bail!("osascript dialog: {}", err.trim());
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(s.trim_end_matches('/').to_string().if_empty_keep(&s))
}

#[cfg(target_os = "macos")]
trait EmptyKeep {
    fn if_empty_keep(self, orig: &str) -> String;
}
#[cfg(target_os = "macos")]
impl EmptyKeep for String {
    fn if_empty_keep(self, orig: &str) -> String {
        if self.is_empty() && orig == "/" { "/".into() } else { self }
    }
}

pub fn choose_file(t: &str) -> anyhow::Result<String> {
    if let Ok(n) = native() {
        return n.file_dialog(DialogKind::OpenFile, t, "");
    }
    #[cfg(target_os = "macos")]
    return macos_osascript_dialog(
        "POSIX path of (choose file with prompt (item 1 of argv) of type {\"public.json\"})",
        &[t],
    );
    #[cfg(not(target_os = "macos"))]
    Err(anyhow::anyhow!("no native platform installed"))
}
pub fn choose_save_file(t: &str, n: &str) -> anyhow::Result<String> {
    if let Ok(nat) = native() {
        return nat.file_dialog(DialogKind::SaveFile, t, n);
    }
    #[cfg(target_os = "macos")]
    return macos_osascript_dialog(
        "POSIX path of (choose file name with prompt (item 1 of argv) default name (item 2 of argv))",
        &[t, n],
    );
    #[cfg(not(target_os = "macos"))]
    Err(anyhow::anyhow!("no native platform installed"))
}
pub fn choose_folder(t: &str) -> anyhow::Result<String> {
    if let Ok(n) = native() {
        return n.file_dialog(DialogKind::OpenFolder, t, "");
    }
    #[cfg(target_os = "macos")]
    return macos_osascript_dialog(
        "POSIX path of (choose folder with prompt (item 1 of argv))",
        &[t],
    );
    #[cfg(not(target_os = "macos"))]
    Err(anyhow::anyhow!("no native platform installed"))
}
pub fn shift_held() -> bool {
    native().is_ok_and(|n| n.shift_held())
}
pub fn reduce_motion() -> bool {
    native().is_ok_and(|n| n.reduce_motion())
}
pub fn window_shot() -> anyhow::Result<Vec<u8>> {
    native()?.window_shot()
}
pub fn copy_image(png: &[u8]) -> anyhow::Result<()> {
    anyhow::ensure!(!png.is_empty(), "no image to copy");
    native()?.copy_image(png)
}
pub fn prepare_app() {
    if let Ok(n) = native() {
        n.prepare_app();
        return;
    }
    #[cfg(target_os = "macos")]
    {
        if std::env::current_exe()
            .ok()
            .and_then(|p| p.to_str().map(|s| s.contains(".app/Contents/MacOS/")))
            .unwrap_or(false)
        {
            let _ = log_to_file();
            use_path_from_login_shell("/bin/zsh");
        }
    }
    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::isatty(0) } == 0 {
            let _ = log_to_file();
            use_path_from_login_shell("/bin/sh");
        }
    }
}
#[cfg(target_os = "macos")]
pub const MOD_KEY: &str = "cmd";
#[cfg(not(target_os = "macos"))]
pub const MOD_KEY: &str = "ctrl";

#[cfg(target_os = "macos")]
pub const MOD_LABEL: &str = "⌘";
#[cfg(not(target_os = "macos"))]
pub const MOD_LABEL: &str = "Ctrl+";

#[cfg(target_os = "macos")]
pub const SHIFT_LABEL: &str = "⇧";
#[cfg(not(target_os = "macos"))]
pub const SHIFT_LABEL: &str = "Shift+";

#[cfg(target_os = "macos")]
pub const BACKSPACE_LABEL: &str = "⌫";
#[cfg(not(target_os = "macos"))]
pub const BACKSPACE_LABEL: &str = "Backspace";

#[cfg(target_os = "macos")]
pub const HAS_NOTIFICATIONS: bool = true;
#[cfg(not(target_os = "macos"))]
pub const HAS_NOTIFICATIONS: bool = false;

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub const HAS_FILE_DIALOG: bool = true;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const HAS_FILE_DIALOG: bool = false;

#[cfg(target_os = "macos")]
pub const HAS_WINDOW_SHOT: bool = true;
#[cfg(not(target_os = "macos"))]
pub const HAS_WINDOW_SHOT: bool = false;
pub fn open_file(path: &str) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut cmd = sb_sys::command("open", &[path]);
    #[cfg(target_os = "linux")]
    let mut cmd = sb_sys::command("xdg-open", &[path]);
    #[cfg(target_os = "windows")]
    let mut cmd = sb_sys::command("cmd", &["/c", "start", "", path]);
    let s = cmd.status()?;
    if s.success() {
        Ok(())
    } else {
        Err(io::Error::other("no app opened it"))
    }
}
#[derive(Debug, Clone)]
pub struct Server {
    pub pid: i32,
    pub name: String,
    pub port: u16,
}
#[cfg(target_os = "macos")]
pub fn servers_in(dir: &Path) -> io::Result<Vec<Server>> {
    use std::collections::HashMap;
    let dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.into());
    let out = sb_sys::command("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpcn"]).output()?;
    let mut pid = 0;
    let mut name = String::new();
    let mut under_cache: HashMap<i32, bool> = HashMap::new();
    let mut result = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().unwrap_or(0)
        } else if let Some(n) = line.strip_prefix('c') {
            name = n.into()
        } else if let Some(n) = line.strip_prefix('n') {
            if pid <= 0 {
                continue;
            }
            let under = *under_cache.entry(pid).or_insert_with(|| {
                sb_sys::command("lsof", &["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
                    .output()
                    .map(|cwd| {
                        String::from_utf8_lossy(&cwd.stdout)
                            .lines()
                            .filter_map(|s| s.strip_prefix('n'))
                            .any(|p| Path::new(p).starts_with(&dir))
                    })
                    .unwrap_or(false)
            });
            if under {
                if let Some(port) = n.rsplit(':').next().and_then(|p| p.parse().ok()) {
                    result.push(Server {
                        pid,
                        name: name.clone(),
                        port,
                    })
                }
            }
        }
    }
    result.sort_by_key(|s| (s.port, s.pid));
    result.dedup_by_key(|s| (s.port, s.pid));
    Ok(result)
}
#[cfg(target_os = "linux")]
pub fn servers_in(dir: &Path) -> io::Result<Vec<Server>> {
    use std::collections::{HashMap, HashSet};
    let dir = fs::canonicalize(dir).unwrap_or(dir.into());
    let mut sockets = HashMap::new();
    for f in ["/proc/net/tcp", "/proc/net/tcp6"] {
        for l in fs::read_to_string(f).unwrap_or_default().lines() {
            let v: Vec<_> = l.split_whitespace().collect();
            if v.len() >= 10 && v[3] == "0A" {
                if let Some(p) = v[1]
                    .split(':')
                    .nth(1)
                    .and_then(|s| u16::from_str_radix(s, 16).ok())
                {
                    sockets.insert(v[9].to_owned(), p);
                }
            }
        }
    }
    let mut out = Vec::new();
    for e in fs::read_dir("/proc")?.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse() else {
            continue;
        };
        let b = e.path();
        if !fs::read_link(b.join("cwd")).is_ok_and(|p| p.starts_with(&dir)) {
            continue;
        }
        let Ok(fds) = fs::read_dir(b.join("fd")) else {
            continue;
        };
        let mut seen = HashSet::new();
        for fd in fds.flatten() {
            if let Ok(p) = fs::read_link(fd.path()) {
                let s = p.to_string_lossy();
                if let Some(port) = s
                    .strip_prefix("socket:[")
                    .and_then(|s| s.strip_suffix(']'))
                    .and_then(|s| sockets.get(s))
                {
                    if seen.insert(*port) {
                        out.push(Server {
                            pid,
                            name: fs::read_to_string(b.join("comm"))
                                .unwrap_or_default()
                                .trim()
                                .into(),
                            port: *port,
                        })
                    }
                }
            }
        }
    }
    out.sort_by_key(|s| s.port);
    Ok(out)
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn servers_in(_dir: &Path) -> io::Result<Vec<Server>> {
    Ok(Vec::new())
}
