//! The coding agents Switchboard drives and where their binaries are. Port of providers.go
//! (minus `driverFor`, which lives with the drivers).

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::hub::Hub;
use crate::traits::{HostCmd, HostSpec};
use crate::types::Meta;

/// Every provider, in the order the UI lists them.
pub const PROVIDERS: [&str; 3] = ["claude", "codex", "gemini"];

/// Display name; anything unknown reads as Claude, like an empty provider.
pub fn provider_name(p: &str) -> &'static str {
    match p {
        "codex" => "Codex",
        "gemini" => "Gemini",
        _ => "Claude",
    }
}

/// A session's provider, defaulting to claude. Port of providerOf(Meta) on the raw field.
pub fn provider_or_claude(provider: &str) -> &str {
    if provider.is_empty() {
        "claude"
    } else {
        provider
    }
}

/// Go `providerOf(m Meta)`.
pub fn provider_of(m: &Meta) -> &str {
    provider_or_claude(&m.provider)
}

/// The one-line install command shown when `provider` is missing on `goos`
/// ("darwin", "linux", "windows", as Go's runtime.GOOS).
pub fn install_command(provider: &str, goos: &str) -> &'static str {
    match provider {
        "codex" => match goos {
            "darwin" => "brew install --cask codex",
            "windows" => r#"powershell -ExecutionPolicy ByPass -c "irm https://chatgpt.com/codex/install.ps1 | iex""#,
            _ => "curl -fsSL https://chatgpt.com/codex/install.sh | CODEX_NON_INTERACTIVE=1 sh",
        },
        "gemini" => {
            if goos == "darwin" {
                "brew install gemini-cli"
            } else {
                "npm install -g @google/gemini-cli"
            }
        }
        _ => {
            if goos == "windows" {
                "irm https://claude.ai/install.ps1 | iex"
            } else {
                "curl -fsSL https://claude.ai/install.sh | bash"
            }
        }
    }
}

/// This machine's OS in Go's runtime.GOOS spelling.
pub fn goos() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// The first provider, in list order, that `installed` says is present.
pub fn first_installed(mut installed: impl FnMut(&str) -> bool) -> &'static str {
    PROVIDERS.iter().copied().find(|p| installed(p)).unwrap_or("")
}

fn is_executable(p: &Path) -> bool {
    let Ok(md) = std::fs::metadata(p) else { return false };
    if !md.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        md.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
}

/// Go's `exec.LookPath`: a name with a separator is checked as is, otherwise PATH is searched.
pub fn look_path(name: &str) -> Option<PathBuf> {
    look_path_in(name, std::env::var_os("PATH"))
}

fn look_path_in(name: &str, path: Option<std::ffi::OsString>) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.contains(std::path::MAIN_SEPARATOR) || name.contains('/') {
        let p = PathBuf::from(name);
        return is_executable(&p).then_some(p);
    }
    let path = path?;
    for dir in std::env::split_paths(&path) {
        let dir = if dir.as_os_str().is_empty() { PathBuf::from(".") } else { dir };
        let p = dir.join(name);
        if is_executable(&p) {
            return Some(p);
        }
        #[cfg(windows)]
        for ext in ["exe", "cmd", "bat"] {
            let p = p.with_extension(ext);
            if is_executable(&p) {
                return Some(p);
            }
        }
    }
    None
}

/// Where `provider`'s binary is on this machine: an override in `bins`, PATH, or for claude
/// the native installer's `~/.local/bin`; the bare name when it is nowhere. Port of Hub.bin.
pub fn resolve_bin(bins: &HashMap<String, String>, provider: &str) -> String {
    resolve_bin_in(bins, provider, std::env::var_os("PATH"), home_dir())
}

fn resolve_bin_in(
    bins: &HashMap<String, String>,
    provider: &str,
    path: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
) -> String {
    let provider = provider_or_claude(provider);
    if let Some(b) = bins.get(provider).filter(|b| !b.is_empty()) {
        return b.clone();
    }
    if let Some(b) = look_path_in(provider, path) {
        return b.to_string_lossy().into_owned();
    }
    if provider == "claude" {
        if let Some(home) = home {
            let local = home.join(".local").join("bin").join("claude");
            if let Some(b) = look_path(&local.to_string_lossy()) {
                return b.to_string_lossy().into_owned();
            }
        }
    }
    provider.to_string()
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    #[allow(deprecated)]
    std::env::home_dir().filter(|h| !h.as_os_str().is_empty())
}

/// The error a launch gives when `provider` is missing, naming the install command.
/// Port of checkBin, with the binary already resolved.
pub fn check_bin(bins: &HashMap<String, String>, provider: &str) -> anyhow::Result<()> {
    let provider = provider_or_claude(provider);
    let b = resolve_bin(bins, provider);
    if look_path(&b).is_none() {
        anyhow::bail!(
            "{} is not installed: {} is not on PATH. Install it with `{}` in a terminal, then send again",
            provider_name(provider),
            provider,
            install_command(provider, goos())
        );
    }
    Ok(())
}

/// The providers installed on this machine, in list order. Port of Hub.agentsHere.
pub fn agents_here(bins: &HashMap<String, String>) -> Vec<String> {
    PROVIDERS.iter().filter(|p| check_bin(bins, p).is_ok()).map(|p| p.to_string()).collect()
}

fn resolve_bin_map(bins: &BTreeMap<String, String>, provider: &str) -> String {
    let provider = provider_or_claude(provider);
    if let Some(b) = bins.get(provider).filter(|b| !b.is_empty()) {
        return b.clone();
    }
    if let Some(b) = look_path_in(provider, std::env::var_os("PATH")) {
        return b.to_string_lossy().into_owned();
    }
    if provider == "claude" {
        if let Some(home) = home_dir() {
            let local = home.join(".local").join("bin").join("claude");
            if let Some(b) = look_path(&local.to_string_lossy()) {
                return b.to_string_lossy().into_owned();
            }
        }
    }
    provider.to_string()
}

struct BinCheck {
    path: String,
    at: Instant,
}

fn bin_cache() -> &'static Mutex<HashMap<String, BinCheck>> {
    static C: OnceLock<Mutex<HashMap<String, BinCheck>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Go `whichOn(on, env, name)`: resolves an executable on a remote host (cached 1m).
pub fn which_on(h: &Hub, on: &str, env: &[String], name: &str) -> anyhow::Result<String> {
    if on.is_empty() {
        let b = h.bin(name);
        return Ok(look_path(&b).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default());
    }
    let key = format!("{on}\0{}\0{name}", env.join("\0"));
    if let Some(c) = bin_cache().lock().get(&key) {
        if c.at.elapsed() < Duration::from_secs(60) {
            return Ok(c.path.clone());
        }
    }
    let Some(host) = h.hosts().host_for(on) else {
        anyhow::bail!("{on} is not connected");
    };
    let script = if name == "claude" {
        r#"command -v claude || { [ -x "$HOME/.local/bin/claude" ] && echo "$HOME/.local/bin/claude"; }"#
    } else {
        r#"command -v "$1""#
    };
    let ctx = sb_hosts::Ctx::background().with_timeout(Duration::from_secs(20));
    let res = host.run(
        &ctx,
        HostCmd {
            argv: vec!["sh".into(), "-c".into(), script.into(), "sh".into(), name.into()],
            env: env.to_vec(),
            timeout: Duration::from_secs(20),
            ..Default::default()
        },
    )?;
    let path = if res.code == 0 {
        String::from_utf8_lossy(&res.out).trim().to_string()
    } else {
        String::new()
    };
    bin_cache().lock().insert(key, BinCheck { path: path.clone(), at: Instant::now() });
    Ok(path)
}

/// Go `Hub.oneShot` (slash.go): starts a short-lived CLI process, writes `lines` to stdin,
/// and returns the first stdout line for which `pick` returns true.
pub fn run_one_shot(
    h: &Hub,
    on: &str,
    env: &[String],
    argv: &[String],
    dir: &str,
    lines: &[String],
    timeout: Duration,
    mut pick: impl FnMut(&[u8]) -> bool + Send + 'static,
) -> anyhow::Result<Vec<u8>> {
    if argv.is_empty() {
        anyhow::bail!("empty command");
    }
    let (tx, rx) = crossbeam_channel::bounded::<Vec<u8>>(1);
    if !on.is_empty() {
        let Some(host) = h.hosts().host_for(on) else {
            anyhow::bail!("{on} is not connected");
        };
        let pick_mu = Mutex::new(pick);
        let tx_cb = tx.clone();
        let proc = host.start(
            HostSpec {
                argv: argv.to_vec(),
                dir: dir.to_string(),
                env: env.to_vec(),
                ..Default::default()
            },
            Box::new(move |b: &[u8]| {
                if (pick_mu.lock())(b) {
                    let _ = tx_cb.try_send(b.to_vec());
                }
            }),
        )?;
        let done_rx = proc.done();
        let write_err = (|| -> anyhow::Result<()> {
            for l in lines {
                let mut buf = l.as_bytes().to_vec();
                buf.push(b'\n');
                proc.write(&buf)?;
            }
            Ok(())
        })();
        let out = if let Err(e) = write_err {
            Err(e)
        } else {
            crossbeam_channel::select! {
                recv(rx) -> msg => match msg {
                    Ok(b) => Ok(b),
                    Err(_) => anyhow::bail!("{} exited without answering", argv[0]),
                },
                recv(done_rx) -> _ => match rx.try_recv() {
                    Ok(b) => Ok(b),
                    Err(_) => anyhow::bail!("{} exited without answering", argv[0]),
                },
                default(timeout) => anyhow::bail!("context deadline exceeded"),
            }
        };
        let _ = proc.close_input();
        proc.kill();
        return out;
    }

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    for kv in env {
        if let Some((k, v)) = kv.split_once('=') {
            cmd.env(k, v);
        }
    }
    let mut child = h.start_process(&mut cmd, false)?;
    let pid = child.id();
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let (done_tx, done_rx) = crossbeam_channel::bounded::<()>(1);
    let tx_rd = tx.clone();
    std::thread::spawn(move || {
        if let Some(out) = stdout {
            let mut reader = BufReader::new(out);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        while buf.last().is_some_and(|&c| c == b'\n' || c == b'\r') {
                            buf.pop();
                        }
                        if pick(&buf) {
                            let _ = tx_rd.try_send(buf.clone());
                        }
                    }
                }
            }
        }
        let _ = done_tx.send(());
    });

    let write_err = (|| -> anyhow::Result<()> {
        if let Some(ref mut s) = stdin {
            for l in lines {
                s.write_all(l.as_bytes())?;
                s.write_all(b"\n")?;
            }
            s.flush()?;
        }
        Ok(())
    })();

    let out = if let Err(e) = write_err {
        Err(e)
    } else {
        crossbeam_channel::select! {
            recv(rx) -> msg => match msg {
                Ok(b) => Ok(b),
                Err(_) => anyhow::bail!("{} exited without answering", argv[0]),
            },
            recv(done_rx) -> _ => match rx.try_recv() {
                Ok(b) => Ok(b),
                Err(_) => anyhow::bail!("{} exited without answering", argv[0]),
            },
            default(timeout) => anyhow::bail!("context deadline exceeded"),
        }
    };
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    h.reaped(pid);
    out
}

impl Hub {
    /// Go `Hub.bin(provider)`.
    pub fn bin(&self, provider: &str) -> String {
        resolve_bin_map(&self.bins, provider)
    }

    /// Go `Hub.binFor(on, name)`.
    pub fn bin_for(&self, on: &str, name: &str) -> String {
        if on.is_empty() {
            return self.bin(name);
        }
        if name == "claude" {
            if let Ok(p) = which_on(self, on, &[], name) {
                if p.ends_with("/.local/bin/claude") {
                    return p;
                }
            }
        }
        name.to_string()
    }

    /// Go `checkBin(h, provider)`.
    pub fn check_bin(&self, provider: &str) -> anyhow::Result<()> {
        let provider = provider_or_claude(provider);
        let b = self.bin(provider);
        if look_path(&b).is_none() {
            anyhow::bail!(
                "{} is not installed: {} is not on PATH. Install it with `{}` in a terminal, then send again",
                provider_name(provider),
                provider,
                install_command(provider, goos())
            );
        }
        Ok(())
    }

    /// Go `Hub.installedHere(p)`.
    pub fn installed_here(&self, p: &str) -> bool {
        self.check_bin(p).is_ok()
    }

    /// Go `Hub.agentsHere()`.
    pub fn agents_here(&self) -> Vec<String> {
        PROVIDERS.iter().filter(|p| self.installed_here(p)).map(|p| p.to_string()).collect()
    }

    /// Go `Hub.watchAgents`: polls every 5s for newly installed local agents and scripts.
    pub fn watch_agents(self: &Arc<Self>) {
        let h = Arc::downgrade(self);
        std::thread::spawn(move || {
            let Some(first) = h.upgrade() else { return };
            let mut last = first.agents_here().join(",");
            drop(first);
            loop {
                std::thread::sleep(Duration::from_secs(5));
                let Some(hub) = h.upgrade() else { return };
                hub.scripts().poll();
                let now = hub.agents_here().join(",");
                if now == last {
                    continue;
                }
                last = now;
                let h1 = hub.clone();
                std::thread::spawn(move || h1.load_claude_models());
                let h2 = hub.clone();
                std::thread::spawn(move || h2.load_codex_models());
                hub.dispatcher.changed();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_names_and_install_commands() {
        assert_eq!(provider_name(""), "Claude");
        assert_eq!(provider_name("codex"), "Codex");
        assert_eq!(install_command("claude", "linux"), "curl -fsSL https://claude.ai/install.sh | bash");
        assert_eq!(install_command("gemini", "darwin"), "brew install gemini-cli");
        assert_eq!(first_installed(|p| p != "claude"), "codex");
        assert_eq!(first_installed(|_| false), "");
    }

    #[test]
    fn a_session_without_claude_fails_with_the_install_command() {
        let bins = HashMap::from([("claude".to_string(), "/nonexistent/zaphod/claude".to_string())]);
        let err = check_bin(&bins, "claude").unwrap_err().to_string();
        assert!(err.contains(install_command("claude", goos())), "the failure says {err:?}");
    }

    // The Go test sets HOME and PATH for the process; resolve_bin_in takes them as arguments
    // so parallel tests do not race on the environment.
    #[cfg(unix)]
    #[test]
    fn claude_is_found_in_the_local_bin_when_path_forgets_it() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("sb-core-b-localbin-{}", std::process::id()));
        let home = root.join("home");
        let empty = root.join("path");
        let bin = home.join(".local").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        let want = bin.join("claude");
        std::fs::write(&want, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&want, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bins = HashMap::new();
        let path = Some(empty.clone().into_os_string());
        let got = resolve_bin_in(&bins, "claude", path.clone(), Some(home.clone()));
        assert_eq!(got, want.to_string_lossy(), "claude resolves to {got:?}");
        let got = resolve_bin_in(&bins, "codex", path, Some(home));
        assert_eq!(got, "codex", "codex resolves to {got:?}, want the bare name");
        let _ = std::fs::remove_dir_all(&root);
    }
}
